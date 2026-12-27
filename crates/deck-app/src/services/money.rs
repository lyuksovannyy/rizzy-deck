//! Amounts of money in the palette: "10,3 USD" shows what that is in the currencies of the user, and
//! "10 canad" which currencies it can mean. [`Calculator::money`] reads and converts, and this makes the rows.
//!
//! # Where the rows stand
//!
//! They have sections of their own, which take part in the order of the results like any other, by score:
//!
//! | What was typed | Place |
//! |---|---|
//! | A code or a sign: `10 usd`, `$5` | Above everything that is matched, however often that was used. Only an exact alias, a calculation and an address are higher |
//! | A name or the start of something: `10 dollar`, `10 tr` | Below a title that has the words as they were typed, such as an application "10 Tricks" for `10 tr`, and above looser matches |
//!
//! An amount with a currency is no calculation, and `10 usd to uah` is no amount alone, so a query never has
//! both kinds of answers.
//!
//! The rows are made of what was typed: they are not tracked, and their ids name only the currency.

use super::Calculator;
use super::finder::{Money, MoneyResult};
use super::rates::RateCredit;
use crate::builtin_keys;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_core::toml::Value;
use deck_math::Currency;
use deck_palette::item::Section as Group;
use deck_palette::providers::Calculator as _;
use deck_palette::query::Route;
use deck_palette::{Accessory, Action, Icon, Item, ItemAction, Provider, Query, Sink, View};
use serde::{Deserialize, Serialize};

/// The id of [`CurrencySettings::currencies`].
pub(crate) const CURRENCIES: &str = "currency.currencies";
/// The id of [`CurrencySettings::download_rates`].
pub(crate) const DOWNLOAD_RATES: &str = "currency.download_rates";

/// Settings section "currency".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrencySettings {
    /// Whether an amount alone, such as "10 USD", is converted in the palette.
    pub show_in_palette: bool,
    /// The currencies that such an amount is converted into, in the order they are shown: codes, signs or
    /// names, see [`Self::targets`].
    pub currencies: Vec<String>,
    /// Whether exchange rates may be fetched, which asks the servers that the setting names. The calculator
    /// had a switch for the European Central Bank alone; who agreed to that is asked again.
    pub download_rates: bool,
}

impl Default for CurrencySettings {
    fn default() -> Self {
        Self {
            show_in_palette: true,
            currencies: Self::DEFAULT.map(str::to_owned).to_vec(),
            // Nothing is fetched unless the user agrees.
            download_rates: false,
        }
    }
}

impl CurrencySettings {
    /// The currencies at first.
    pub const DEFAULT: [&'static str; 3] = ["USD", "EUR", "BTC"];

    /// The currencies of [`Self::currencies`], each once. What is no currency is left out.
    pub fn targets(&self) -> Vec<&'static Currency> {
        let mut targets = Vec::new();
        let known = self.currencies.iter();
        for currency in known.filter_map(|text| Currency::find(text)) {
            if !targets.contains(&currency) {
                targets.push(currency);
            }
        }
        targets
    }

    /// [`Self::currencies`] with this one at the end, or without it if it is there.
    fn toggled(&self, currency: &Currency) -> Vec<String> {
        let mut list = self.currencies.clone();
        list.retain(|text| Currency::find(text) != Some(currency));
        if list.len() == self.currencies.len() {
            list.push(currency.code().to_owned());
        }
        list
    }
}

impl Section for CurrencySettings {
    const NAME: &'static str = "currency";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        vec![
            new("show_in_palette", "Convert amounts in palette", SettingKind::Toggle)
                .with_description(
                    "Type an amount and a currency, by its code, sign or name. Naming the target as well, as in \"USD to UAH\", works without this.",
                )
                .with_keywords(["money", "exchange", "convert", "dollar", "euro"]),
            new("currencies", "Convert into", SettingKind::List)
                .with_description("The currencies that an amount is shown in, in this order.")
                .with_keywords([
                    "currencies", "money", "crypto", "bitcoin", "dollar", "euro", "exchange",
                ]),
            new("download_rates", "Download exchange rates", SettingKind::Toggle)
                .with_description(
                    "Without them nothing is converted. Whole tables are downloaded when you convert \
                     money: exchange rates about twice a day from Frankfurter, or if that fails from \
                     ExchangeRate-API or the European Central Bank, and prices of crypto currencies at \
                     most every 15 minutes from CoinLore. What you type is not sent.",
                )
                .with_keywords([
                    "currency",
                    "money",
                    "network",
                    "privacy",
                    "fetch",
                    "update",
                    "frankfurter",
                    "exchangerate-api",
                    "european central bank",
                    "coinlore",
                ]),
        ]
    }
}

/// The score of rows for a code or a sign: above the best match with the most usage, below an alias.
const CERTAIN: f64 = 200.0;
/// The score of the others: a title that has the words as typed has 100.
const LIKELY: f64 = 95.0;
/// How many currencies are offered to complete the text.
const MAX_COMPLETIONS: usize = 12;

/// Rows for an amount of money.
pub(super) struct MoneyProvider {
    calculator: Calculator,
    settings: SettingsStore,
}

impl MoneyProvider {
    pub fn new(calculator: Calculator, settings: SettingsStore) -> Self {
        Self {
            calculator,
            settings,
        }
    }
}

impl Provider for MoneyProvider {
    fn id(&self) -> &str {
        "currency"
    }

    fn title(&self) -> &str {
        "Currency Conversion"
    }

    fn accepts(&self, query: &Query) -> bool {
        matches!(query.route(), Route::Root | Route::Calculator)
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        // Most of what is typed has no digit, and then there is nothing to look up.
        if !query.text().contains(|c: char| c.is_ascii_digit()) {
            return;
        }
        let settings = self.settings.get::<CurrencySettings>();
        if !settings.show_in_palette {
            return;
        }
        let Some(money) = self.calculator.money(query.text()) else {
            return;
        };
        let rows = Rows {
            calculator: &self.calculator,
            targets: settings.targets(),
            settings,
            query,
            money: &money,
        };
        rows.add(sink);
    }
}

/// What the rows are made of.
struct Rows<'a> {
    calculator: &'a Calculator,
    settings: CurrencySettings,
    targets: Vec<&'static Currency>,
    query: &'a Query,
    money: &'a Money,
}

impl Rows<'_> {
    fn add(&self, sink: &mut Sink) {
        let input = &self.money.input;
        let score = if input.is_code { CERTAIN } else { LIKELY };
        let from = input.currency();
        let group = Group::Custom(format!("{} \u{b7} {}", self.money.typed, from.title()));
        if let Some(problem) = &self.money.problem {
            let mut row = Item::new(
                "currency:problem",
                &problem.reason,
                group.clone(),
                problem.fix.clone(),
            )
            .with_detail(&problem.detail)
            .with_icon(Icon::symbol("coins"));
            if problem.fix != open_settings() {
                row = row.with_action(open_settings());
            }
            // While it is a guess what is meant, Enter must not switch something on: that takes the
            // completion on top first.
            let below = if input.is_exact { 0.0 } else { 2.0 };
            sink.push(self.finish(row, score - below));
        } else if self.money.results.is_empty() {
            let row = Item::new(
                "currency:nothing",
                "No other currency to convert into",
                group.clone(),
                ItemAction::new("Choose Currencies", settings_at(CURRENCIES)),
            )
            .with_subtitle("Add some to your list")
            .with_icon(Icon::symbol("coins"));
            sink.push(self.finish(row, score));
        }
        for result in &self.money.results {
            let row = self.result(result, group.clone());
            sink.push(self.finish(row, score));
        }
        // The code of a coin can be on the way to the name of money: "pol" to "polish zloty".
        if !input.is_code || from.is_crypto() {
            // One that was typed by its name is there already. The others are for who meant them.
            let known = usize::from(input.is_exact);
            let others = input.currencies.iter().skip(known).take(MAX_COMPLETIONS);
            for (index, currency) in others.enumerate() {
                let is_best = index == 0 && !input.is_exact;
                sink.push(self.completion(currency, is_best).with_score(LIKELY - 1.0));
            }
        }
    }

    /// What all rows of the answer have in common.
    fn finish(&self, row: Item, score: f64) -> Item {
        let input = &self.money.input;
        // Also for "10 dollar", or else Tab would take the first of the others.
        let best = (!input.is_code).then(|| self.query.edited(&input.typed_in(input.currency())));
        row.completing(best).with_score(score).untracked()
    }

    fn result(&self, result: &MoneyResult, group: Group) -> Item {
        let (from, to) = (self.money.input.currency(), result.to);
        let id = format!("currency:to:{}", to.code());
        let listed = self.toggle(to);
        let Some(amount) = &result.amount else {
            let title = match result.is_fetching {
                true => result.note.clone(),
                false => format!("No rate for {}", to.code()),
            };
            let detail = match result.is_fetching {
                true => String::new(),
                false => result.note.clone(),
            };
            return Item::new(id, title, group, open_settings())
                .with_subtitle(to.title())
                .with_detail(detail)
                .with_icon(icon_of(to))
                .with_action(listed);
        };
        let copy = |title: String, text: String| ItemAction::new(title, Action::CopyText(text));
        let with_code = format!("{} {}", amount.display, to.code());
        let mut detail = vec![amount.rate.clone(), result.note.clone()];
        let named = result.credits.iter().filter(|credit| credit.is_required);
        detail.extend(named.map(|credit| credit.text.to_owned()));
        detail.retain(|part| !part.is_empty());

        let mut row = Item::new(
            id,
            // The rate is a day's or a minute's, and no bank gives it.
            format!("\u{2248} {with_code}"),
            group,
            // As other programs read it, like every result of the calculator.
            copy(format!("Copy {}", amount.plain), amount.plain.clone()),
        )
        .with_subtitle(to.title())
        .with_detail(detail.join(" \u{b7} "))
        .with_icon(icon_of(to));
        if amount.plain != amount.display {
            let title = format!("Copy as Shown ({})", amount.display);
            row = row.with_action(copy(title, amount.display.clone()));
        }
        row = row
            .with_action(copy(format!("Copy with Code ({with_code})"), with_code))
            .with_action(copy(
                format!("Copy Rate ({})", amount.rate),
                amount.rate.clone(),
            ))
            .with_action(self.swap(from, to))
            .with_action(listed);
        if !self.targets.contains(&from) {
            row = row.with_action(self.toggle(from));
        }
        row.with_action(ItemAction::new(
            "Open Currency Settings",
            settings_at(CURRENCIES),
        ))
        .with_actions(result.credits.iter().map(open_source))
    }

    /// The same amount the other way around: among the user's currencies if this one is there, too, else into
    /// this one alone.
    fn swap(&self, from: &'static Currency, to: &'static Currency) -> ItemAction {
        let other = self.money.input.typed_in(to);
        let into = format!("{other} to {}", from.code());
        // The calculator reads some codes as something else, such as a cup.
        let is_listed = self.targets.contains(&from);
        let query = match !is_listed && self.calculator.evaluate(&into).is_some() {
            true => &into,
            false => &other,
        };
        ItemAction::new(
            format!("Swap ({into})"),
            Action::SetQuery(self.query.edited(query)),
        )
    }

    fn completion(&self, currency: &'static Currency, is_best: bool) -> Item {
        // A code is complete, and Tab must not turn it into another one.
        let is_open = !self.money.input.is_code;
        let typed = self.money.input.typed_in(currency);
        let query = self.query.edited(&typed);
        let complete = Action::SetQuery(query.clone());
        let mut row = Item::new(
            format!("currency:from:{}", currency.code()),
            currency.title(),
            Group::Custom("Currencies".to_owned()),
            ItemAction::new(format!("Convert {typed}"), complete),
        )
        .with_subtitle(currency.code())
        .with_icon(icon_of(currency))
        .with_action(self.toggle(currency))
        .with_action(ItemAction::new(
            "Open Currency Settings",
            settings_at(CURRENCIES),
        ))
        .completing(is_open.then_some(query))
        .untracked();
        if is_best && let Some(tab) = builtin_keys::COMPLETE_QUERY.shortcut() {
            row = row.with_accessory(Accessory::Shortcut(tab));
        }
        row
    }

    /// Puts a currency into the user's list or takes it out.
    fn toggle(&self, currency: &'static Currency) -> ItemAction {
        let code = currency.code();
        let title = match self.targets.contains(&currency) {
            true => format!("Remove {code} from Your List"),
            false => format!("Add {code} to Your List"),
        };
        let list = self.settings.toggled(currency);
        let change = Action::SetSetting {
            id: CURRENCIES.to_owned(),
            value: Value::from(list),
        };
        ItemAction::new(title, change)
    }
}

fn settings_at(id: &str) -> Action {
    Action::PushView(View::Settings {
        focus: Some(id.to_owned()),
    })
}

/// Leads to where the rates can be switched on and fetched.
pub(super) fn open_settings() -> ItemAction {
    ItemAction::new("Open in Settings", settings_at(DOWNLOAD_RATES))
}

fn open_source(credit: &RateCredit) -> ItemAction {
    let site = credit.url.trim_start_matches("https://");
    let site = site.split('/').next().unwrap_or(site);
    let open = Action::OpenUrl {
        url: credit.url.to_owned(),
        browser: None,
        private: false,
    };
    let site = site.trim_start_matches("www.");
    ItemAction::new(format!("Open {site}"), open)
}

/// The sign of a currency where it has one that is short enough for an icon.
fn icon_of(currency: &Currency) -> Icon {
    match currency.sign().filter(|sign| sign.chars().count() == 1) {
        Some(sign) => Icon::Emoji(sign.to_owned()),
        None if currency.is_crypto() => Icon::symbol("coins"),
        None => Icon::symbol("banknote"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_takes_a_currency_in_and_out_and_keeps_the_rest() {
        let list = ["EURO", "nonsense", "usd", "\u{20ac}"].map(str::to_owned);
        let settings = CurrencySettings {
            currencies: list.to_vec(),
            ..CurrencySettings::default()
        };
        let find = |code: &str| Currency::find(code).unwrap();
        assert_eq!(settings.targets(), [find("EUR"), find("USD")]);
        assert_eq!(settings.toggled(find("EUR")), ["nonsense", "usd"]);
        let more = settings.toggled(find("UAH"));
        assert_eq!(more, ["EURO", "nonsense", "usd", "\u{20ac}", "UAH"]);
    }

    #[test]
    fn every_setting_has_a_descriptor() {
        let store = SettingsStore::in_memory();
        store.register::<CurrencySettings>();
        for setting in CurrencySettings::descriptors() {
            let value = store.get_value(&setting.id).unwrap();
            store.set_value(&setting.id, value).unwrap();
        }
        for id in [CURRENCIES, DOWNLOAD_RATES, "currency.show_in_palette"] {
            assert!(store.get_value(id).is_some(), "{id}");
        }
    }
}
