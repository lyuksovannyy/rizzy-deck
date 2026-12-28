//! The search engine of the command palette: programs, commands, settings, the web, calculations
//! and what extensions add. The palette's window shows it through
//! [`EngineModel`](crate::palette::EngineModel).

use super::keybindings::Bindings;
use super::layouts::shortcut_setting;
use super::money::{CurrencySettings, DOWNLOAD_RATES, MoneyProvider, open_settings};
use super::rates::{
    ExchangeRates, FetchNow, Permission, RateCredit, RatesReport, Standing, credits_of,
};
use super::recent::{Recent, RecentFilesProvider};
use super::state::lock;
use super::{Extensions, sentence};
use deck_core::command::CommandRegistry;
use deck_core::flume::Receiver;
use deck_core::paths::Paths;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_math::{
    AngleMode, Category, Clock, Conversion, Currency, Evaluation, Kind, MathError, MathErrorKind,
    MoneyInput, NumberFormat, Quote, RateProvider, Session, Value, amount_text, convert_all,
    rate_text, typed_text,
};
use deck_palette::open::Opener;
use deck_palette::providers::{
    CALCULATION_EXAMPLE, CalcProblem, CalcResult, Calculator as Calculates, Fetch,
};
use deck_palette::{Action, ItemAction, Palette, PaletteDeps, Start};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

/// Settings section "calculator".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalculatorSettings {
    /// What plain numbers are in trigonometry.
    pub angles: Angles,
    /// The separators of a result.
    pub number_format: NumberStyle,
}

/// See [`CalculatorSettings::angles`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Angles {
    /// `sin(pi / 2)` is 1.
    #[default]
    Radians,
    /// `sin(90)` is 1.
    Degrees,
}

/// See [`CalculatorSettings::number_format`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumberStyle {
    /// 1,234.5
    #[default]
    CommaPoint,
    /// 1.234,5
    PointComma,
    /// 1 234,5
    SpaceComma,
    /// 1234.5
    Plain,
}

impl NumberStyle {
    const fn format(self) -> NumberFormat {
        let (group_separator, decimal_separator) = match self {
            Self::CommaPoint => (Some(','), '.'),
            Self::PointComma => (Some('.'), ','),
            // One that does not break the line.
            Self::SpaceComma => (Some('\u{a0}'), ','),
            Self::Plain => (None, '.'),
        };
        NumberFormat {
            group_separator,
            decimal_separator,
        }
    }
}

impl Section for CalculatorSettings {
    const NAME: &'static str = "calculator";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        vec![
            new(
                "angles",
                "Angles",
                SettingKind::choice([("radians", "Radians"), ("degrees", "Degrees")]),
            )
            .with_description(
                "What 30 means in sin(30). With a unit, as in sin(30\u{b0}), both work.",
            )
            .with_keywords(["trigonometry", "sin", "cos", "math"]),
            new(
                "number_format",
                "Number format",
                SettingKind::choice([
                    ("comma_point", "1,234.5"),
                    ("point_comma", "1.234,5"),
                    ("space_comma", "1 234,5"),
                    ("plain", "1234.5"),
                ]),
            )
            .with_description("How results are shown, and how 1.000 and 1,000 are read in amounts of money. A copied result is always like 1234.5.")
            .with_keywords(["separator", "decimal", "thousands"]),
        ]
    }
}

/// Whether the settings allow to fetch rates at the moment.
fn may_download(settings: &SettingsStore) -> Permission {
    let settings = settings.clone();
    Arc::new(move || settings.get::<CurrencySettings>().download_rates)
}

/// Where the calculator has its settings and rates from.
struct Source {
    settings: SettingsStore,
    rates: ExchangeRates,
    /// What the session was set up with last, and which rates.
    applied: Mutex<Option<(CalculatorSettings, bool, u64)>>,
    /// Shows the results again, once there is a palette.
    show_again: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl Source {
    fn may_download(&self) -> bool {
        self.settings.get::<CurrencySettings>().download_rates
    }

    /// Shows the results again, for when new rates have come.
    fn shows_again(self: &Arc<Self>) -> impl Fn() + Send + Sync + 'static {
        let weak = Arc::downgrade(self);
        move || {
            let source = weak.upgrade();
            if let Some(show) = source.as_ref().and_then(|source| source.show_again.get()) {
                show();
            }
        }
    }
}

/// An amount of money and what it comes to in the user's currencies.
#[derive(Debug, Clone, PartialEq)]
pub struct Money {
    /// What was read: the amount, and the currencies that it can be in, best first. The results are for the
    /// first one.
    pub input: MoneyInput,
    /// The amount as it was understood, with all its digits, such as "10.30 USD".
    pub typed: String,
    /// One for each currency of the settings, in their order, without the one that was typed. Empty if there
    /// is no other one in the settings, or if there is a problem.
    pub results: Vec<MoneyResult>,
    /// Why nothing can be converted, and what helps: the rates are off, on their way, or not to be had, or
    /// there is none for the currency that was typed.
    pub problem: Option<CalcProblem>,
}

/// An amount in one of the user's currencies.
#[derive(Debug, Clone, PartialEq)]
pub struct MoneyResult {
    /// The currency.
    pub to: &'static Currency,
    /// The amount, or `None` if there is no rate; `note` then says so.
    pub amount: Option<MoneyAmount>,
    /// How old the rate is, such as "Rate of 24 Dec" or "Price of 15:49", or why there is none.
    pub note: String,
    /// Whether the rate is on its way.
    pub is_fetching: bool,
    /// Whose rates these are. Those that are [required](RateCredit::is_required) have to be shown with it.
    pub credits: Vec<RateCredit>,
}

/// The texts of a [`MoneyResult`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneyAmount {
    /// For the user, such as "1,234.50".
    pub display: String,
    /// The bare number, which other programs can read, such as "1234.50".
    pub plain: String,
    /// The rate, such as "1 USD = 44.944 UAH".
    pub rate: String,
}

/// Stands in for the rates, to see which ones a calculation needs.
#[derive(Default)]
struct Asked(Mutex<Vec<(String, String)>>);

impl RateProvider for Asked {
    fn rate(&self, from: &str, to: &str) -> Option<f64> {
        lock(&self.0).push((from.to_owned(), to.to_owned()));
        Some(1.0)
    }
}

fn is_coin(code: &str) -> bool {
    Currency::find(code).is_some_and(Currency::is_crypto)
}

/// Whether the code of a currency is in a result, such as "20 USD/h".
fn has_currency(result: &str) -> bool {
    let mut words = result.split(|c: char| !c.is_alphanumeric());
    words.any(|word| Currency::all().iter().any(|it| it.code() == word))
}

/// The calculator, which remembers its last answer ("ans") and variables ("x = 5") until the
/// application quits. Clones share the memory.
#[derive(Clone, Default)]
pub struct Calculator {
    session: Arc<Mutex<Session>>,
    source: Option<Arc<Source>>,
}

impl Calculator {
    /// A calculator that follows [`CalculatorSettings`].
    fn with_settings(settings: SettingsStore, rates: ExchangeRates) -> Self {
        Self {
            session: Arc::default(),
            source: Some(Arc::new(Source {
                settings,
                rates,
                applied: Mutex::default(),
                show_again: OnceLock::new(),
            })),
        }
    }

    /// What `text` comes to, or `None` if it is not a calculation. Nothing is remembered.
    pub fn preview(&self, text: &str) -> Option<Evaluation> {
        self.calculate(text)?.ok()
    }

    /// `None` if it does not look like a calculation.
    fn calculate(&self, text: &str) -> Option<Result<Evaluation, MathError>> {
        self.follow_settings();
        let session = lock(&self.session);
        (session.is_math_like(text)).then(|| session.preview(text))
    }

    fn follow_settings(&self) {
        let Some(source) = &self.source else {
            return;
        };
        let (book, revision) = source.rates.book();
        let settings = source.settings.get::<CalculatorSettings>();
        let wanted = (settings, source.may_download(), revision);
        let mut applied = lock(&source.applied);
        if applied.as_ref() == Some(&wanted) {
            return;
        }
        let rates = (wanted.1 && source.rates.standing() == Standing::Ready)
            .then_some(book as Arc<dyn RateProvider>);
        let mut session = lock(&self.session);
        session.set_angle_mode(match wanted.0.angles {
            Angles::Radians => AngleMode::Radians,
            Angles::Degrees => AngleMode::Degrees,
        });
        session.set_number_format(wanted.0.number_format.format());
        session.set_rates(rates);
        *applied = Some(wanted);
    }

    /// The pairs of currencies that `text` converts, which takes rates.
    fn pairs_in(&self, text: &str) -> Vec<(String, String)> {
        let asked = Arc::new(Asked::default());
        let mut session = lock(&self.session).clone();
        session.set_rates(Some(asked.clone()));
        // Whether it comes to anything does not matter here.
        let _ = session.preview(text);
        std::mem::take(&mut *lock(&asked.0))
    }

    /// Sees to it that the rates are there and not old, if the user allows that; with `coins` those of crypto
    /// currencies, too.
    fn refresh_rates(&self, coins: bool) {
        let Some(source) = &self.source else {
            return;
        };
        if !source.may_download() {
            return;
        }
        source.rates.refresh(coins, source.shows_again());
        // They may have come from the file.
        self.follow_settings();
    }

    /// Remembers this result as the last answer, because the user took it. Give it what
    /// [`Self::preview`] returned when the result was shown, and once: calculated again, "ans * 2"
    /// is something else.
    pub fn commit(&self, result: &Evaluation) {
        lock(&self.session).commit(result);
    }
}

impl Calculates for Calculator {
    fn evaluate(&self, text: &str) -> Option<CalcResult> {
        let mut result = self.preview(text);
        let mut note = String::new();
        let pairs = self.pairs_if_money(text, result.as_ref());
        if !pairs.is_empty() {
            let is_coins = |(from, to): &(String, String)| is_coin(from) || is_coin(to);
            self.refresh_rates(pairs.iter().any(is_coins));
            // With the rates that have come, maybe from the file.
            result = self.preview(text);
            note = self.note_on(&pairs);
        }
        let result = result?;
        let mut alternatives = Vec::new();
        if let (Kind::Number | Kind::Radix(_), Value::Number(number)) = (result.kind, &result.value)
            && let Some(whole) = number.as_int()
            && let Ok(whole) = u128::try_from(whole)
            && whole > 9
        {
            for (name, text) in [
                ("Decimal", whole.to_string()),
                ("Hexadecimal", format!("{whole:#x}")),
                ("Binary", format!("{whole:#b}")),
                ("Octal", format!("{whole:#o}")),
            ] {
                if text != result.copy_text {
                    alternatives.push((name.to_owned(), text));
                }
            }
        }
        // "1.234 BTC" would be a thousand where the point groups.
        let decimal = lock(&self.session).number_format().decimal_separator;
        let typed = match decimal != '.' && has_currency(&result.copy_text) {
            true => result.copy_text.replace('.', &decimal.to_string()),
            false => String::new(),
        };
        Some(CalcResult {
            typed,
            display: result.formatted,
            copy: result.copy_text,
            expression: String::new(),
            alternatives,
            note,
        })
    }

    fn problem(&self, text: &str) -> Option<CalcProblem> {
        let error = self.calculate(text)?.err()?;
        if error.kind != MathErrorKind::NoRate {
            return None;
        }
        if let Some(problem) = self.rates_problem() {
            return Some(problem);
        }
        // There are rates, but not this one.
        let source = self.source.as_ref()?;
        Some(match source.rates.is_fetching() {
            true => getting_rates(),
            false => CalcProblem {
                reason: sentence(&error.message).trim_end_matches('.').to_owned(),
                detail: "None of the sources publishes it".into(),
                fix: open_settings(),
            },
        })
    }
}

const GETTING: &str = "Getting exchange rates\u{2026}";

fn getting_rates() -> CalcProblem {
    CalcProblem {
        reason: GETTING.into(),
        detail: String::new(),
        fix: open_settings(),
    }
}

impl Calculator {
    /// Why nothing at all can be converted.
    fn rates_problem(&self) -> Option<CalcProblem> {
        let source = self.source.as_ref()?;
        if !source.may_download() {
            let turn_on = Action::SetSetting {
                id: DOWNLOAD_RATES.into(),
                value: true.into(),
            };
            return Some(CalcProblem {
                reason: "Exchange rates are off".into(),
                detail: "Download them from Frankfurter and CoinLore, or else ExchangeRate-API and the European Central Bank".into(),
                fix: ItemAction::new("Turn On", turn_on),
            });
        }
        match source.rates.standing() {
            Standing::Ready => None,
            Standing::Fetching => Some(getting_rates()),
            Standing::Failed(error) => Some(CalcProblem {
                reason: "Exchange rates are not available".into(),
                detail: sentence(&error),
                fix: open_settings(),
            }),
        }
    }

    /// [`Self::pairs_in`], asked only of what may have some.
    fn pairs_if_money(&self, text: &str, result: Option<&Evaluation>) -> Vec<(String, String)> {
        let may = result.is_none_or(|result| result.kind == Kind::Quantity(Category::Currency))
            && lock(&self.session).is_math_like(text);
        if may { self.pairs_in(text) } else { Vec::new() }
    }

    /// How old the oldest rate of these is, with the credit that has to be there.
    fn note_on(&self, pairs: &[(String, String)]) -> String {
        let Some(source) = &self.source else {
            return String::new();
        };
        let book = source.rates.book().0;
        let quotes = pairs.iter().filter_map(|(from, to)| book.quote(from, to));
        let mut all = Quote {
            rate: 1.0,
            as_of: None,
            sources: Vec::new(),
        };
        for quote in quotes {
            all.as_of = all.as_of.into_iter().chain(quote.as_of).min();
            all.sources.extend(quote.sources);
        }
        let has_coin = pairs.iter().any(|(from, to)| is_coin(from) || is_coin(to));
        let mut note = source.rates.note(&all, has_coin);
        for credit in credits_of(&all.sources) {
            if credit.is_required {
                note = format!("{note} \u{b7} {}", credit.text);
            }
        }
        note
    }

    /// What `text` comes to in the user's currencies, if it is an amount of money and nothing else: "10,3 USD",
    /// "10us", "$5", "10 canadian dollar". `None` for everything else, also for conversions with a target, which
    /// [`evaluate`](Calculates::evaluate) knows.
    ///
    /// Like `evaluate`, this is for every keystroke: it returns at once and starts to fetch rates if they are
    /// missing or old and the user allows it. When they have come, the palette asks again.
    pub fn money(&self, text: &str) -> Option<Money> {
        let source = self.source.as_ref()?;
        let settings = source.settings.get::<CalculatorSettings>();
        let targets = source.settings.get::<CurrencySettings>().targets();
        let format = settings.number_format.format();
        let input = MoneyInput::parse(text, &targets, format)?;
        self.follow_settings();
        // Such as "10 tr" with a variable "tr".
        if lock(&self.session).is_math_like(text) {
            return None;
        }
        let from = input.currency();
        if targets.iter().all(|to| *to == from) {
            // There is nothing to fetch rates for, nor to say about them.
            return Some(Money {
                typed: typed_text(input.amount, from, format),
                input,
                results: Vec::new(),
                problem: None,
            });
        }
        let mut involved = targets.iter().chain([&from]);
        self.refresh_rates(involved.any(|currency| currency.is_crypto()));
        let problem = self
            .rates_problem()
            .or_else(|| self.no_rate_for(from, source));
        let results = match &problem {
            Some(_) => Vec::new(),
            None => {
                let book = source.rates.book().0;
                let found = convert_all(input.amount, from, &targets, &*book);
                let results = found.into_iter();
                results
                    .map(|found| money_result(&source.rates, from, found, format))
                    .collect()
            }
        };
        Some(Money {
            typed: typed_text(input.amount, from, format),
            input,
            results,
            problem,
        })
    }

    /// Why an amount of this currency cannot be converted into any other, though there are rates.
    fn no_rate_for(&self, from: &'static Currency, source: &Source) -> Option<CalcProblem> {
        if source.rates.book().0.has(from) {
            return None;
        }
        Some(match source.rates.is_fetching() {
            true => getting_rates(),
            false => CalcProblem {
                reason: format!("No rate for {}", from.code()),
                detail: source.rates.why_missing(from),
                fix: open_settings(),
            },
        })
    }

    /// How it stands with the sources of rates, for the settings.
    pub fn rates_report(&self) -> Option<RatesReport> {
        self.source.as_ref().map(|source| source.rates.report())
    }

    /// Tells each time that the report has changed.
    pub fn rate_changes(&self) -> Option<Receiver<()>> {
        self.source.as_ref().map(|source| source.rates.subscribe())
    }

    /// Asks for new rates because the user wants them, if the settings allow it and they are not new already.
    pub fn fetch_rates_now(&self) -> FetchNow {
        match &self.source {
            Some(source) if source.may_download() => source.rates.fetch_now(source.shows_again()),
            _ => FetchNow::NotNeeded,
        }
    }
}

fn money_result(
    rates: &ExchangeRates,
    from: &'static Currency,
    Conversion { to, converted }: Conversion,
    format: NumberFormat,
) -> MoneyResult {
    let Some(converted) = converted else {
        let is_fetching = rates.is_fetching();
        return MoneyResult {
            to,
            amount: None,
            note: match is_fetching {
                true => GETTING.to_owned(),
                false => rates.why_missing(to),
            },
            is_fetching,
            credits: Vec::new(),
        };
    };
    let quote = converted.quote;
    let has_coin = from.is_crypto() || to.is_crypto();
    MoneyResult {
        to,
        amount: Some(MoneyAmount {
            display: amount_text(converted.amount, to, format),
            plain: amount_text(converted.amount, to, NumberFormat::PLAIN),
            rate: rate_text(from, to, quote.rate, format),
        }),
        note: rates.note(&quote, has_coin),
        is_fetching: false,
        credits: credits_of(&quote.sources),
    }
}

/// What the palette offers before anything is typed: what the application is for, then its pages.
/// The voices are too many to list; their page has them, and so has a search.
fn start() -> Start {
    let commands = |ids: &[&str]| ids.iter().map(|id| format!("command:{id}")).collect();
    let mut suggested: Vec<String> = commands(&[
        "recorder.start",
        "soundboard.open",
        "macros.open",
        "ai.ask",
        "microphone.toggle_mute",
        crate::commands::OPEN_SETTINGS,
    ]);
    suggested.push(CALCULATION_EXAMPLE.into());
    let pages = crate::pages::all().iter();
    Start {
        suggested,
        first: pages
            .map(|page| format!("command:{}.open", page.id))
            .collect(),
        unlisted: commands(&["voice.set."]),
    }
}

/// What the exchange rates come through, and how old they are by.
pub(super) struct RatesFrom {
    pub fetch: Option<Arc<dyn Fetch>>,
    pub clock: Arc<dyn Clock>,
}

/// The search engine and its calculator. Clones share them; any thread may use it.
#[derive(Clone)]
pub struct Finder {
    engine: Palette,
    calculator: Calculator,
    opener: Arc<dyn Opener>,
}

impl Finder {
    pub(super) fn new(
        mut deps: PaletteDeps,
        rates: RatesFrom,
        extensions: &Extensions,
        recent: &Recent,
        paths: &Paths,
    ) -> Self {
        let settings: SettingsStore = deps.settings.clone();
        let file = paths.cache_dir.join("palette/exchange-rates.json");
        let may_download = may_download(&settings);
        let rates = ExchangeRates::new(file, rates.fetch, rates.clock, may_download);
        let calculator = Calculator::with_settings(settings.clone(), rates);
        let settings_of_money = settings.clone();
        deps.start = start();
        deps.more_settings = vec![shortcut_setting()];
        let commands: CommandRegistry = deps.commands.clone();
        let opener = deps.opener.clone();
        deps = deps
            .with_calculator(Arc::new(calculator.clone()))
            .with_shortcuts(Arc::new(move |id| {
                let command = commands.get(id.as_str())?;
                Bindings::load(&settings).of(&command)
            }));
        let engine = Palette::new(deps);
        engine.add_provider(Arc::new(MoneyProvider::new(
            calculator.clone(),
            settings_of_money,
        )));
        engine.add_provider(Arc::new(RecentFilesProvider(recent.clone())));
        engine.add_stream_provider(extensions.palette_rows());
        if let Some(source) = &calculator.source {
            // It was made a moment ago, so nobody has set it.
            let _ = source.show_again.set(Box::new(engine.show_again()));
        }
        Self {
            engine,
            calculator,
            opener,
        }
    }

    /// The engine: query it, add providers to it, look at programs and browsers.
    pub fn engine(&self) -> &Palette {
        &self.engine
    }

    /// The calculator behind the palette, for other fields that take calculations.
    pub fn calculator(&self) -> &Calculator {
        &self.calculator
    }

    /// Opens addresses, files and programs. It starts other processes, so not on the main thread.
    pub fn opener(&self) -> &Arc<dyn Opener> {
        &self.opener
    }
}

#[cfg(test)]
mod tests {
    use super::super::rates::fake::{FIRST, TestClock, World};
    use super::*;
    use crate::services::money::CURRENCIES;

    #[test]
    fn the_calculator_remembers_what_was_taken() {
        let calculator = Calculator::default();
        let show = |text| calculator.evaluate(text).map(|result| result.copy);
        assert_eq!(show("2+2"), Some("4".into()));
        assert_eq!(show("firefox"), None);
        assert_eq!(show("ans * 10"), None, "seeing a result is not taking it");
        let commit = |text| calculator.commit(&calculator.preview(text).unwrap());
        commit("2+2");
        assert_eq!(show("ans * 10"), Some("40".into()));
        commit("size = 12");
        assert_eq!(show("size / 3"), Some("4".into()));
    }

    #[test]
    fn whole_numbers_come_in_other_bases() {
        let result = Calculator::default().evaluate("200 + 55").unwrap();
        assert!(
            result
                .alternatives
                .contains(&("Hexadecimal".into(), "0xff".into()))
        );
        assert!(
            Calculator::default()
                .evaluate("1 + 2")
                .unwrap()
                .alternatives
                .is_empty()
        );
    }

    /// A calculator that may fetch rates from `world`.
    struct Stand {
        calculator: Calculator,
        settings: SettingsStore,
        world: Arc<World>,
        change: deck_core::flume::Receiver<()>,
        _folder: tempfile::TempDir,
    }

    impl Stand {
        fn new(world: World) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let settings = SettingsStore::in_memory();
            settings.register::<CalculatorSettings>();
            settings.register::<CurrencySettings>();
            let world = Arc::new(world);
            let file = folder.path().join("rates.json");
            let may_download = may_download(&settings);
            let rates =
                ExchangeRates::new(file, Some(world.clone()), TestClock::new(), may_download);
            let calculator = Calculator::with_settings(settings.clone(), rates);
            let (changed, change) = deck_core::flume::unbounded();
            let show = Box::new(move || {
                let _ = changed.send(());
            });
            let source = calculator.source.as_ref().unwrap();
            assert!(source.show_again.set(show).is_ok());
            Self {
                calculator,
                settings,
                world,
                change,
                _folder: folder,
            }
        }

        /// Allows the rates and waits until those that `text` needs have come, or will not.
        fn fetch_for(&self, text: &str) {
            self.settings.set_value(DOWNLOAD_RATES, true).unwrap();
            let _ = (self.calculator.evaluate(text), self.calculator.money(text));
            let rates = &self.calculator.source.as_ref().unwrap().rates;
            while rates.is_fetching() {
                let wait = std::time::Duration::from_secs(20);
                self.change.recv_timeout(wait).unwrap();
            }
        }

        /// The results as (amount, note).
        fn money(&self, text: &str) -> Vec<(String, String)> {
            let money = self.calculator.money(text).unwrap();
            assert_eq!(money.problem, None, "{text}");
            let results = money.results.into_iter();
            let amount = |result: &MoneyResult| match &result.amount {
                Some(amount) => format!("{} {}", amount.display, result.to.code()),
                None => String::new(),
            };
            results.map(|r| (amount(&r), r.note)).collect()
        }
    }

    #[test]
    fn the_calculator_follows_its_settings() {
        let stand = Stand::new(World::default());
        let (calculator, settings) = (&stand.calculator, &stand.settings);
        let show = |text| calculator.evaluate(text).unwrap().display;
        assert_eq!(show("1000 * 1.5"), "1,500");
        assert!(show("sin(90)").starts_with("0.8939966"));
        settings.set_value("calculator.angles", "degrees").unwrap();
        assert_eq!(show("sin(90)"), "1");
        for (style, shown) in [
            ("point_comma", "1.500,5"),
            ("space_comma", "1\u{a0}500,5"),
            ("plain", "1500.5"),
        ] {
            (settings.set_value("calculator.number_format", style)).unwrap();
            assert_eq!(show("1000 * 1.5 + 0.5"), shown);
        }
    }

    #[test]
    fn money_takes_rates_which_the_user_has_to_allow() {
        let stand = Stand::new(World::default());
        let calculator = &stand.calculator;
        assert!(calculator.evaluate("100 EUR to USD").is_none());
        let problem = calculator.problem("100 EUR to USD").unwrap();
        assert_eq!(problem.reason, "Exchange rates are off");
        let money = calculator.money("10 usd").unwrap();
        assert_eq!(money.problem, Some(problem));
        assert_eq!(money.results, []);
        assert_eq!(
            stand.world.asked().len(),
            0,
            "nothing is fetched without permission"
        );
        assert!(calculator.problem("2 + 2").is_none());
        assert!(calculator.problem("5 km to kg").is_none());

        stand.settings.set_value(DOWNLOAD_RATES, true).unwrap();
        calculator.evaluate("2 + 2").unwrap();
        assert!(calculator.money("10 us states").is_none());
        assert_eq!(stand.world.asked().len(), 0, "nor before they are needed");
        stand.fetch_for("100 EUR to USD");
        let result = calculator.evaluate("100 EUR to USD").unwrap();
        assert_eq!(result.display, "125.00 USD");
        assert_eq!(result.note, "Rate of 27 Dec");
        assert_eq!(calculator.evaluate("2 + 2").unwrap().note, "");
        assert_eq!(
            stand.world.asked().len(),
            1,
            "no prices of crypto currencies"
        );
        assert_eq!(
            calculator.evaluate("100 EUR to UAH").unwrap().display,
            "5,000.00 UAH"
        );
        let problem = calculator.problem("100 EUR to QNT").unwrap();
        assert_eq!(problem.reason, "No exchange rate from EUR to QNT");

        stand.settings.set_value(DOWNLOAD_RATES, false).unwrap();
        assert!(calculator.evaluate("100 EUR to USD").is_none());
        assert!(calculator.money("10 usd").unwrap().problem.is_some());
    }

    #[test]
    fn who_agreed_to_the_central_bank_is_asked_again() {
        // In the section of the calculator, where the switch was.
        let settings: CalculatorSettings =
            deck_core::toml::from_str("angles = \"degrees\"\nexchange_rates = true").unwrap();
        assert_eq!(settings.angles, Angles::Degrees);
        assert!(!CurrencySettings::default().download_rates);
    }

    #[test]
    fn an_amount_is_shown_in_the_currencies_of_the_user() {
        let stand = Stand::new(World::default());
        stand.fetch_for("10,3 USD");
        assert_eq!(stand.world.asked().len(), 2, "money and crypto currencies");
        let row = |amount: &str, note: &str| (amount.to_owned(), note.to_owned());
        let day = "Rate of 27 Dec";
        assert_eq!(
            stand.money("10,3 USD"),
            [row("8.24 EUR", day), row("0.000206 BTC", "Price of 16:53")]
        );
        assert_eq!(stand.money("10US"), stand.money("10 dollar"));
        assert_eq!(
            stand.money("100 uah"),
            [
                row("2.50 USD", day),
                row("2.00 EUR", day),
                row("0.00005 BTC", day)
            ]
        );

        // As the user writes them, and one that is no currency.
        let list = [
            "EURO", "USD", "RUB", "ETH", "usdt", "eur", "nonsense", "QNT",
        ];
        let list = deck_core::toml::Value::from(list.map(str::to_owned).to_vec());
        stand.settings.set_value(CURRENCIES, list).unwrap();
        let amounts: Vec<_> = stand.money("0,5 btc").into_iter().map(|(a, _)| a).collect();
        assert_eq!(
            amounts,
            [
                "20,000.00 EUR",
                "25,000.00 USD",
                "1,800,000.00 RUB",
                "15.625 ETH",
                "24,996.37 USDT",
                ""
            ]
        );
        let why = "None of the sources publishes it now";
        assert_eq!(stand.money("1 usd").last().unwrap().1, why);
        // Without a rate for what was typed there is one thing to say, not one for each currency.
        let money = stand.calculator.money("1 qnt").unwrap();
        let problem = money.problem.unwrap();
        assert_eq!(
            (&*problem.reason, &*problem.detail),
            ("No rate for QNT", why)
        );
        assert_eq!(money.results, []);

        let money = stand.calculator.money("1000,5 us").unwrap();
        assert_eq!(
            (money.typed.as_str(), money.input.is_exact),
            ("1,000.50 USD", false)
        );
        assert_eq!(
            money.input.currencies[1].code(),
            "USDT",
            "what else it can be"
        );
        let rubles = money.results[1].amount.as_ref().unwrap();
        assert_eq!(rubles.display, "72,036.00");
        assert_eq!(rubles.plain, "72036.00");
        assert_eq!(rubles.rate, "1 USD = 72 RUB");
        assert_eq!(money.results[1].credits.len(), 1);

        for other in ["10", "10 us states", "10 usd to uah", "2 + 2", "10 min"] {
            assert_eq!(stand.calculator.money(other), None, "{other}");
        }
    }

    #[test]
    fn without_another_currency_nothing_is_fetched() {
        let stand = Stand::new(World::default());
        for list in [vec!["USD".to_owned()], Vec::new()] {
            let list = deck_core::toml::Value::from(list);
            stand.settings.set_value(CURRENCIES, list).unwrap();
            for may_download in [false, true] {
                (stand.settings.set_value(DOWNLOAD_RATES, may_download)).unwrap();
                let money = stand.calculator.money("10 usd").unwrap();
                assert_eq!((money.problem, money.results), (None, Vec::new()));
            }
        }
        let rates = &stand.calculator.source.as_ref().unwrap().rates;
        assert!(!rates.is_fetching());
        assert_eq!(stand.world.asked(), []);
    }

    #[test]
    fn an_amount_means_the_same_alone_and_in_a_conversion() {
        let stand = Stand::new(World::default());
        stand.fetch_for("1 EUR");
        for (style, alone, typed) in [
            ("comma_point", "1.25 USD", "1.00 EUR"),
            ("point_comma", "1.250,00 USD", "1.000,00 EUR"),
        ] {
            (stand.settings.set_value("calculator.number_format", style)).unwrap();
            assert_eq!(stand.money("1.000 eur")[0].0, alone);
            let money = stand.calculator.money("1.000 eur").unwrap();
            assert_eq!(money.typed, typed);
            let explicit = stand.calculator.evaluate("1.000 eur to usd").unwrap();
            assert_eq!(explicit.display, alone);
        }
        // Going on with a result, too.
        let result = stand.calculator.evaluate("1,234 btc to btc").unwrap();
        assert_eq!((&*result.copy, &*result.typed), ("1.234 BTC", "1,234 BTC"));
        let again = stand
            .calculator
            .evaluate(&format!("{} to btc", result.typed));
        assert_eq!(again.unwrap().copy, result.copy);
        assert_eq!(stand.calculator.evaluate("1,5 km + 1 m").unwrap().typed, "");
        // The heading has what was typed, not what it would be rounded to.
        for (text, typed) in [("0,5 jpy", "0,5 JPY"), ("0,015 usd", "0,015 USD")] {
            assert_eq!(stand.calculator.money(text).unwrap().typed, typed);
        }
    }

    #[test]
    fn a_variable_is_not_a_currency() {
        let stand = Stand::new(World::default());
        let calculator = &stand.calculator;
        assert!(calculator.money("10 tr").is_some());
        calculator.commit(&calculator.preview("tr = 5").unwrap());
        assert_eq!(calculator.money("10 tr"), None);
        assert_eq!(calculator.evaluate("10 tr").unwrap().copy, "50");
    }

    #[test]
    fn the_credit_that_a_source_wants_is_on_the_result() {
        let world = World::default();
        world.fail(FIRST);
        let stand = Stand::new(world);
        stand.fetch_for("10 usd to uah");
        let result = stand.calculator.evaluate("10 usd to uah").unwrap();
        assert_eq!(result.display, "410.00 UAH");
        assert_eq!(
            result.note,
            "Rate of 27 Dec \u{b7} Rates By Exchange Rate API"
        );
        let money = stand.calculator.money("10 uah").unwrap();
        assert!(money.results[0].credits[0].is_required);
    }

    #[test]
    fn without_a_network_the_calculator_says_so() {
        let stand = Stand::new(World::offline());
        stand.fetch_for("1 EUR to USD");
        assert!(stand.calculator.evaluate("1 EUR to USD").is_none());
        let problem = stand.calculator.problem("1 EUR to USD").unwrap();
        assert_eq!(problem.reason, "Exchange rates are not available");
        assert_eq!(problem.detail, "No route to host.");
        let money = stand.calculator.money("1 EUR").unwrap();
        assert_eq!(money.typed, "1.00 EUR");
    }
}
