//! Converting money in the palette, from typing to the results, and the settings for it, in windows that are
//! laid out but not shown. The rates are made up; there is no network.

#[path = "support/menu.rs"]
mod menu;

use deck_core::settings::SettingsStore;
use deck_core::toml::Value;
use deck_palette::apps::{App as Program, Launch};
use deck_palette::open::CommandLine;
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ClipboardItem, Entity, MouseButton, Pixels, Point,
    TestAppContext, Window, point, px, size,
};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::palette::{Accessory, PaletteView, Row, RowKind};
use rizzy_deck::services::CurrencySettings;
use rizzy_deck::services::headless::{Headless, settle};

struct Stand {
    app: Headless,
    view: Entity<PaletteView>,
    window: AnyWindowHandle,
    _folder: tempfile::TempDir,
}

fn act(cx: &mut TestAppContext, window: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn has_text(window: &Window, part: &str) -> bool {
    gpui_kit::base::test_support::snapshots(window)
        .iter()
        .any(|element| element.label().is_some_and(|label| label.contains(part)))
}

impl Stand {
    /// The palette over running services, with this list of currencies, and rates allowed or not.
    fn new(cx: &mut TestAppContext, list: &[&str], may_download: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.services
            .settings
            .update::<CurrencySettings>(|settings| {
                settings.currencies = list.iter().map(ToString::to_string).collect();
                settings.download_rates = may_download;
            })
            .unwrap();
        app.install(cx);
        let mut view = None;
        let window = cx.open_window(size(px(750.0), px(480.0)), |window, cx| {
            let palette = cx.new(|cx| PaletteView::new(window, cx));
            view = Some(palette.clone());
            Root::new(palette, window, cx)
        });
        let (view, window) = (view.unwrap(), window.into());
        act(cx, window, |window, cx| {
            view.update(cx, |view, cx| view.focus(window, cx));
        });
        Self {
            app,
            view,
            window,
            _folder: folder,
        }
    }

    /// With the usual currencies.
    fn usual(cx: &mut TestAppContext) -> Self {
        Self::new(cx, &["USD", "EUR", "BTC"], true)
    }

    fn press(&self, cx: &mut TestAppContext, key: &'static str) {
        act(cx, self.window, |window, cx| window.press(key, cx));
    }

    /// Types this in place of what is in the field, and waits until no rates are on their way.
    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.press(cx, mod_key!("a"));
        self.press(cx, "backspace");
        act(cx, self.window, |window, cx| window.input(text, cx));
        self.wait_for_rates(cx);
    }

    fn wait_for_rates(&self, cx: &mut TestAppContext) {
        let calculator = self.app.services.finder.calculator().clone();
        settle(cx, "getting the rates", |_| {
            !calculator.rates_report().unwrap().is_fetching
        });
        // What came last may still be on its way to the window.
        let view = self.view.clone();
        settle(cx, "showing them", |cx| {
            view.read_with(cx, |view, _| {
                !view
                    .rows()
                    .any(|row| row.title.starts_with("Getting") || detail(row).contains("updating"))
            })
        });
    }

    fn rows(&self, cx: &TestAppContext) -> Vec<Row> {
        self.view
            .read_with(cx, |view, _| view.rows().cloned().collect())
    }

    /// The titles of the amounts.
    fn amounts(&self, cx: &TestAppContext) -> Vec<String> {
        let rows = self.rows(cx).into_iter();
        rows.filter(|row| row.id.starts_with("currency:to:"))
            .map(|row| row.title.to_string())
            .collect()
    }

    /// The currencies that are offered to complete the text.
    fn completions(&self, cx: &TestAppContext) -> Vec<String> {
        let rows = self.rows(cx).into_iter();
        rows.filter_map(|row| Some(row.id.strip_prefix("currency:from:")?.to_owned()))
            .collect()
    }

    fn row(&self, cx: &TestAppContext, id: &str) -> Row {
        let rows = self.rows(cx);
        let ids: Vec<_> = rows.iter().map(|row| row.id.to_string()).collect();
        let found = rows.into_iter().find(|row| row.id.as_ref() == id);
        found.unwrap_or_else(|| panic!("no {id} in {ids:?}"))
    }

    fn selected(&self, cx: &TestAppContext) -> String {
        self.view.read_with(cx, |view, _| {
            view.selected_row()
                .map_or(String::new(), |row| row.id.to_string())
        })
    }

    fn typed(&self, cx: &TestAppContext) -> String {
        self.view
            .read_with(cx, |view, cx| view.query(cx).to_string())
    }

    fn list(&self) -> Vec<String> {
        self.app
            .services
            .settings
            .get::<CurrencySettings>()
            .currencies
    }

    /// Does this with the row that is selected, through the panel of actions.
    fn choose(&self, cx: &mut TestAppContext, title: &str) {
        let row = self
            .view
            .read_with(cx, |view, _| view.selected_row().cloned());
        let row = row.unwrap();
        let titles: Vec<_> = row.actions.iter().map(|action| &*action.title).collect();
        let place = titles.iter().position(|it| *it == title);
        let place = place.unwrap_or_else(|| panic!("no {title} in {titles:?}"));
        self.press(cx, mod_key!("k"));
        for _ in 0..place {
            self.press(cx, "down");
        }
        self.press(cx, "enter");
    }

    fn wait_for_clipboard(&self, cx: &mut TestAppContext, text: &str) {
        settle(cx, text, |cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            copied.as_deref() == Some(text)
        });
        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(String::new())));
    }
}

fn detail(row: &Row) -> &str {
    match &row.kind {
        RowKind::Detailed(detail) => detail,
        _ => "",
    }
}

/// What the user wrote when asking for this.
#[gpui_kit::test]
fn every_example_shows_the_amount_in_the_currencies_of_the_list(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    for (text, expected) in [
        (
            "10,3 USD",
            ["\u{2248} 8.24 EUR", "\u{2248} 0.000206 BTC"].as_slice(),
        ),
        ("10US", &["\u{2248} 8.00 EUR", "\u{2248} 0.0002 BTC"]),
        (
            "10 btc",
            &["\u{2248} 500,000.00 USD", "\u{2248} 400,000.00 EUR"],
        ),
        (
            "10 uah",
            &[
                "\u{2248} 0.25 USD",
                "\u{2248} 0.20 EUR",
                "\u{2248} 0.000005 BTC",
            ],
        ),
        (
            "10 rub",
            &[
                "\u{2248} 0.139 USD",
                "\u{2248} 0.111 EUR",
                "\u{2248} 0.00000278 BTC",
            ],
        ),
        (
            "10 rup",
            &[
                "\u{2248} 0.125 USD",
                "\u{2248} 0.10 EUR",
                "\u{2248} 0.0000025 BTC",
            ],
        ),
        (
            "10 tr",
            &[
                "\u{2248} 0.25 USD",
                "\u{2248} 0.20 EUR",
                "\u{2248} 0.000005 BTC",
            ],
        ),
        ("10 dollar", &["\u{2248} 8.00 EUR", "\u{2248} 0.0002 BTC"]),
        (
            "10 canadian dollar",
            &[
                "\u{2248} 8.33 USD",
                "\u{2248} 6.67 EUR",
                "\u{2248} 0.00016667 BTC",
            ],
        ),
    ] {
        stand.type_text(cx, text);
        assert_eq!(stand.amounts(cx), expected, "{text}");
        assert!(stand.selected(cx).starts_with("currency:to:"), "{text}");
    }
    let row = stand.row(cx, "currency:to:EUR");
    assert_eq!(row.subtitle, "Euro");
    assert_eq!(detail(&row), "1 CAD = 0.66667 EUR \u{b7} Rate of 27 Dec");
    act(cx, stand.window, |window, _| {
        assert!(has_text(window, "Rate of 27 Dec"), "it is on the screen");
    });
    // The currencies of the user's own example, of which some are crypto currencies.
    stand
        .app
        .services
        .settings
        .update::<CurrencySettings>(|settings| {
            settings.currencies = ["EURO", "USD", "RUB", "ETH", "USDT"]
                .map(str::to_owned)
                .into();
        })
        .unwrap();
    stand.type_text(cx, "10 uah");
    assert_eq!(stand.amounts(cx).len(), 5);
    let ether = stand.row(cx, "currency:to:ETH");
    assert!(
        detail(&ether).contains("Rate of 27 Dec"),
        "the older of the two"
    );
}

#[gpui_kit::test]
fn an_explicit_conversion_and_a_sum_stay_as_they_were(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    for text in ["10 usd to uah", "2 + 2", "10 min to s", "= 10 usd to uah"] {
        stand.type_text(cx, text);
        assert_eq!(stand.selected(cx), "calculator:result", "{text}");
        assert!(stand.amounts(cx).is_empty() && stand.completions(cx).is_empty());
    }
    for text in ["10", "usd", "windows 10", "10 us states"] {
        stand.type_text(cx, text);
        assert!(stand.amounts(cx).is_empty(), "{text}");
    }
    // The prefix of the calculator leaves out everything else, and stays when something is completed.
    stand.type_text(cx, "=10 dol");
    assert!(
        stand
            .rows(cx)
            .iter()
            .all(|row| row.id.starts_with("currency:"))
    );
    stand.press(cx, "tab");
    assert_eq!(stand.typed(cx), "=10 USD");
}

#[gpui_kit::test]
fn tab_completes_the_best_currency_and_a_row_any_other(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    stand.type_text(cx, "10,3 dol");
    let offered = stand.completions(cx);
    assert_eq!(offered[..4], ["USD", "AUD", "CAD", "HKD"], "{offered:?}");
    let best = stand.row(cx, "currency:from:USD");
    assert!(
        matches!(best.accessory, Accessory::Shortcut(_)),
        "it says Tab"
    );
    let other = stand.row(cx, "currency:from:CAD");
    assert_eq!(other.accessory, Accessory::None);
    assert_eq!(
        (&*other.title, &*other.subtitle),
        ("Canadian Dollar", "CAD")
    );
    stand.press(cx, "tab");
    assert_eq!(stand.typed(cx), "10,3 USD");
    assert_eq!(stand.amounts(cx)[0], "\u{2248} 8.24 EUR");
    assert!(stand.completions(cx).is_empty(), "nothing else is meant");
    // Now there is nothing to complete, and it moves on.
    assert_eq!(stand.selected(cx), "currency:to:EUR");
    stand.press(cx, "tab");
    assert_eq!(stand.selected(cx), "currency:to:BTC");

    // A row that was selected completes itself, with Tab or Enter.
    for key in ["tab", "enter"] {
        stand.type_text(cx, "10,3 dol");
        while stand.selected(cx) != "currency:from:CAD" {
            stand.press(cx, "down");
        }
        stand.press(cx, key);
        settle(cx, "completing", |cx| stand.typed(cx) == "10,3 CAD");
        assert_eq!(stand.amounts(cx)[0], "\u{2248} 8.58 USD");
    }
    // A name that is there in full also offers the longer ones.
    stand.type_text(cx, "10 dollar");
    assert_eq!(stand.completions(cx)[0], "AUD");
    stand.press(cx, "tab");
    assert_eq!(stand.typed(cx), "10 USD", "the one that is converted");
    // The code of a coin is certain, and yet it may be the start of something else. Tab keeps it.
    for (text, other) in [("10 pol", "PLN"), ("10 eth", "ETB")] {
        stand.type_text(cx, text);
        assert!(stand.selected(cx).starts_with("currency:to:"), "{text}");
        assert!(stand.completions(cx).iter().any(|it| it == other), "{text}");
        stand.press(cx, "tab");
        assert_eq!(stand.typed(cx), text);
    }
    // The list of the user comes first among equals.
    stand.type_text(cx, "10 us");
    assert_eq!(stand.completions(cx)[..2], ["USD", "USDT"]);
}

/// Ranking: see the documentation of `services::money`.
#[gpui_kit::test]
fn a_program_with_these_words_goes_first_unless_the_currency_is_certain(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    let program = |name: &str| Program {
        id: name.to_owned(),
        name: name.to_owned(),
        description: String::new(),
        keywords: Vec::new(),
        icon: None,
        path: None,
        launch: Launch::Command(CommandLine::new("true", [""; 0])),
        actions: Vec::new(),
    };
    let names = [
        "10 Tricks",
        "10 Dollar Store",
        "10 BTC Miner",
        "1 Tab Runner 0",
    ];
    stand.app.install_apps(names.map(program).to_vec());
    settle(cx, "finding the programs", |cx| {
        stand.type_text(cx, "10 tr");
        stand.selected(cx) == "app:10 Tricks"
    });
    assert_eq!(stand.amounts(cx).len(), 3, "the money is below");
    // Tab still completes, because nothing else can be meant by it.
    stand.press(cx, "tab");
    assert_eq!(stand.typed(cx), "10 TRY");
    stand.type_text(cx, "10 dollar");
    assert_eq!(stand.selected(cx), "app:10 Dollar Store");
    stand.type_text(cx, "10 btc");
    assert_eq!(stand.selected(cx), "currency:to:USD");
    assert!(
        stand
            .rows(cx)
            .iter()
            .any(|row| row.id == "app:10 BTC Miner")
    );
    // Nor does it matter how often that was used.
    let engine = stand.app.services.finder.engine();
    let found = engine.query("10 btc").items;
    let miner = found.iter().find(|item| item.id == "app:10 BTC Miner");
    for _ in 0..50 {
        engine.record_use(miner.unwrap());
    }
    stand.type_text(cx, "10 btc ");
    assert_eq!(stand.selected(cx), "currency:to:USD");
}

#[gpui_kit::test]
fn what_is_copied_is_what_the_action_says(cx: &mut TestAppContext) {
    let stand = Stand::new(cx, &["USD", "UAH"], true);
    stand.type_text(cx, "0,5 btc");
    let row = stand.row(cx, "currency:to:USD");
    let titles: Vec<_> = row.actions.iter().map(|it| it.title.to_string()).collect();
    let expected = [
        "Copy 25000.00",
        "Copy as Shown (25,000.00)",
        "Copy with Code (25,000.00 USD)",
        "Copy Rate (1 BTC = 50,000 USD)",
        "Swap (0,5 USD to BTC)",
        "Remove USD from Your List",
        "Add BTC to Your List",
        "Open Currency Settings",
        "Open coinlore.com",
    ];
    assert_eq!(titles, expected);
    // Enter, the keys of the second action, and the panel.
    stand.press(cx, "enter");
    stand.wait_for_clipboard(cx, "25000.00");
    stand.press(cx, mod_key!("enter"));
    stand.wait_for_clipboard(cx, "25,000.00");
    stand.choose(cx, "Copy with Code (25,000.00 USD)");
    stand.wait_for_clipboard(cx, "25,000.00 USD");
    stand.choose(cx, "Copy Rate (1 BTC = 50,000 USD)");
    stand.wait_for_clipboard(cx, "1 BTC = 50,000 USD");
    stand.choose(cx, "Open coinlore.com");
    settle(cx, "opening the source", |_| {
        let opened = stand.app.opened.list();
        opened
            .iter()
            .any(|it| it.contains("https://www.coinlore.com/"))
    });
}

#[gpui_kit::test]
fn a_right_click_offers_the_same_and_changes_the_list(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    stand.type_text(cx, "10 uah");
    let menus = Menus(stand.window);
    menus.right_click(cx, ("row", 1_usize));
    assert_eq!(stand.selected(cx), "currency:to:EUR");
    let titles = stand.row(cx, "currency:to:EUR").actions;
    let place = |title: &str| titles.iter().position(|it| it.title == title).unwrap();
    act(cx, stand.window, |window, _| {
        for (index, action) in titles.iter().enumerate().take(6) {
            let shown = window.find(("palette-action", index));
            assert_eq!(shown.label(), Some(&*action.title));
        }
    });
    let remove = place("Remove EUR from Your List");
    act(cx, stand.window, |window, cx| {
        window.click(("palette-action", remove), cx);
    });
    settle(cx, "removing the euro", |_| stand.list() == ["USD", "BTC"]);
    settle(cx, "showing the rest", |cx| stand.amounts(cx).len() == 2);

    // What was typed can be added, and swapped with a result.
    stand.press(cx, "up");
    stand.choose(cx, "Add UAH to Your List");
    settle(cx, "adding the hryvnia", |_| {
        stand.list() == ["USD", "BTC", "UAH"]
    });
    stand.type_text(cx, "10 uah");
    stand.choose(cx, "Swap (10 USD to UAH)");
    settle(cx, "swapping", |cx| stand.typed(cx) == "10 USD");
    assert_eq!(stand.amounts(cx).last().unwrap(), "\u{2248} 400.00 UAH");
    // Without it in the list, the way back is an explicit conversion.
    stand.type_text(cx, "10,5 gbp");
    stand.choose(cx, "Swap (10,5 USD to GBP)");
    settle(cx, "swapping", |cx| stand.typed(cx) == "10,5 USD to GBP");
    settle(cx, "calculating", |cx| {
        stand.selected(cx) == "calculator:result"
    });

    stand.type_text(cx, "10 cad");
    stand.choose(cx, "Open Currency Settings");
    settle(cx, "opening the settings", |cx| {
        let others = cx.windows().into_iter();
        let mut others = others.filter(|window| *window != stand.window);
        others.next().is_some_and(|window| {
            let mut found = false;
            act(cx, window, |window, _| {
                found = has_text(window, "Currencies to convert into")
            });
            found
        })
    });
}

#[gpui_kit::test]
fn nothing_is_fetched_or_switched_on_by_accident(cx: &mut TestAppContext) {
    let stand = Stand::new(cx, &["USD", "EUR"], false);
    // While it is a guess, Enter completes.
    stand.type_text(cx, "10 tr");
    assert_eq!(stand.selected(cx), "currency:from:TRY");
    assert_eq!(
        stand.row(cx, "currency:problem").title,
        "Exchange rates are off"
    );
    stand.press(cx, "enter");
    settle(cx, "completing", |cx| stand.typed(cx) == "10 TRY");
    assert_eq!(stand.app.rates.count(), 0);
    assert_eq!(stand.selected(cx), "currency:problem");
    let problem = stand.row(cx, "currency:problem");
    assert_eq!(problem.actions[0].title, "Turn On");
    for source in [
        "Frankfurter",
        "CoinLore",
        "ExchangeRate-API",
        "European Central Bank",
    ] {
        assert!(detail(&problem).contains(source), "{source}");
    }
    stand.press(cx, "enter");
    settle(cx, "switching the rates on", |cx| {
        stand.amounts(cx).len() == 2
    });
    assert_eq!(stand.amounts(cx)[0], "\u{2248} 0.25 USD");
    assert_eq!(
        stand.app.rates.count(),
        1,
        "one table, and no crypto currencies"
    );
}

#[gpui_kit::test]
fn missing_and_old_rates_are_said(cx: &mut TestAppContext) {
    let stand = Stand::new(cx, &["USD", "EUR", "QNT", "BTC"], true);
    stand.app.rates.hold(true);
    act(cx, stand.window, |window, cx| window.input("10 usd", cx));
    let waiting = stand.row(cx, "currency:problem");
    assert_eq!(waiting.title, "Getting exchange rates\u{2026}");
    stand.app.rates.hold(false);
    stand.wait_for_rates(cx);
    settle(cx, "the rates", |cx| stand.amounts(cx).len() == 3);
    let missing = stand.row(cx, "currency:to:QNT");
    assert_eq!(missing.title, "No rate for QNT");
    assert_eq!(detail(&missing), "None of the sources publishes it now");
    assert!(
        missing
            .actions
            .iter()
            .all(|it| !it.title.starts_with("Copy"))
    );
    let price = stand.row(cx, "currency:to:BTC");
    assert_eq!(detail(&price), "1 BTC = 50,000 USD \u{b7} Price of 16:53");
    stand.type_text(cx, "3 qnt");
    assert_eq!(stand.row(cx, "currency:problem").title, "No rate for QNT");
    assert!(stand.amounts(cx).is_empty());

    // Days later and without a network the old ones are used, and it says so.
    stand.app.rates.go_offline();
    stand.app.rate_clock.wait(3 * 24 * 3600);
    stand.type_text(cx, "10 eur");
    let old = "1 EUR = 1.25 USD \u{b7} Rate of 27 Dec, could not be updated";
    settle(cx, "the age", |cx| {
        detail(&stand.row(cx, "currency:to:USD")) == old
    });
    let price = stand.row(cx, "currency:to:BTC");
    assert!(detail(&price).contains("could not be updated"), "{price:?}");
}

#[gpui_kit::test]
fn without_a_network_at_first_there_is_a_reason(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    stand.app.rates.go_offline();
    stand.type_text(cx, "10 usd");
    let problem = stand.row(cx, "currency:problem");
    assert_eq!(problem.title, "Exchange rates are not available");
    assert_eq!(detail(&problem), "No route to host.");
}

#[gpui_kit::test]
fn the_name_that_a_source_asks_for_is_beside_its_rates(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    stand.app.rates.lose_the_first();
    stand.type_text(cx, "10 uah");
    let row = stand.row(cx, "currency:to:USD");
    let expected = "1 UAH = 0.02439 USD \u{b7} Rate of 27 Dec \u{b7} Rates By Exchange Rate API";
    assert_eq!(detail(&row), expected);
    assert!(
        row.actions
            .iter()
            .any(|it| it.title == "Open exchangerate-api.com")
    );
}

#[gpui_kit::test]
fn it_can_be_switched_off_and_the_list_can_be_empty(cx: &mut TestAppContext) {
    let stand = Stand::new(cx, &["USD"], true);
    stand.type_text(cx, "10 usd");
    let nothing = stand.row(cx, "currency:nothing");
    assert_eq!(nothing.actions[0].title, "Choose Currencies");
    let settings = &stand.app.services.settings;
    settings
        .set_value("currency.show_in_palette", false)
        .unwrap();
    stand.type_text(cx, "10 eur");
    assert!(
        !stand
            .rows(cx)
            .iter()
            .any(|row| row.id.starts_with("currency:"))
    );
    stand.type_text(cx, "10 eur to usd");
    assert_eq!(stand.selected(cx), "calculator:result", "this still works");
}

// The settings.

struct Page {
    app: Headless,
    window: AnyWindowHandle,
    _folder: tempfile::TempDir,
}

impl Page {
    /// The settings of currency conversion, in a window high enough to need no scrolling.
    fn new(cx: &mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        let window = cx.open_window(size(px(1000.0), px(1600.0)), |window, cx| {
            let page = cx.new(|cx| SettingsPage::new(window, cx));
            page.update(cx, |page, cx| page.show_section("currency", window, cx));
            Root::new(page, window, cx)
        });
        cx.run_until_parked();
        Self {
            app,
            window: window.into(),
            _folder: folder,
        }
    }

    fn list(&self) -> Vec<String> {
        self.app
            .services
            .settings
            .get::<CurrencySettings>()
            .currencies
    }

    fn click(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) {
        act(cx, self.window, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &'static str) {
        act(cx, self.window, |window, cx| window.press(key, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, text: &str) -> bool {
        let mut found = false;
        // What another view changed shows with the frame after the next.
        act(cx, self.window, |_, _| {});
        act(cx, self.window, |window, _| found = has_text(window, text));
        found
    }

    /// Adds what is on top after typing this.
    fn add(&self, cx: &mut TestAppContext, text: &str) {
        self.click(cx, "add-currency");
        act(cx, self.window, |window, cx| window.input(text, cx));
        self.press(cx, "enter");
    }
}

#[gpui_kit::test]
fn the_list_is_added_to_ordered_and_reset(cx: &mut TestAppContext) {
    let page = Page::new(cx);
    assert_eq!(page.list(), ["USD", "EUR", "BTC"]);
    act(cx, page.window, |window, _| {
        assert!(
            window.try_find("reset-currencies").is_none(),
            "nothing to reset"
        );
    });
    // By name, by code, and one of the last in the list.
    page.add(cx, "hryv");
    page.add(cx, "pln");
    page.add(cx, "USDT");
    assert_eq!(page.list(), ["USD", "EUR", "BTC", "UAH", "PLN", "USDT"]);
    // One that is there is not offered again.
    page.click(cx, "add-currency");
    act(cx, page.window, |window, cx| window.input("hryvnia", cx));
    page.press(cx, "enter");
    page.press(cx, "escape");
    assert_eq!(page.list().len(), 6);

    // The keyboard: the last one goes up, the first one away.
    page.click(cx, ("currency", 5_usize));
    page.press(cx, "alt-up");
    page.press(cx, "alt-up");
    assert_eq!(page.list(), ["USD", "EUR", "BTC", "USDT", "UAH", "PLN"]);
    page.press(cx, "alt-down");
    assert_eq!(page.list(), ["USD", "EUR", "BTC", "UAH", "USDT", "PLN"]);
    for _ in 0..9 {
        page.press(cx, "up");
    }
    page.press(cx, "alt-up");
    page.press(cx, "delete");
    assert_eq!(page.list(), ["EUR", "BTC", "UAH", "USDT", "PLN"]);
    assert!(page.shows(cx, "Removed \u{201c}US Dollar\u{201d}."));
    page.click(cx, "undo-currencies");
    assert_eq!(page.list(), ["USD", "EUR", "BTC", "UAH", "USDT", "PLN"]);
    page.click(cx, ("remove-currency", 1_usize));
    assert_eq!(page.list(), ["USD", "BTC", "UAH", "USDT", "PLN"]);

    page.click(cx, "reset-currencies");
    assert_eq!(page.list(), ["USD", "EUR", "BTC"]);
    page.click(cx, "undo-currencies");
    assert_eq!(page.list(), ["USD", "BTC", "UAH", "USDT", "PLN"]);
}

/// Where a dragged currency goes when it is let go over the upper or the lower half of a row.
fn half_of(window: &Window, index: usize, lower: bool) -> Point<Pixels> {
    let row = window.find(("currency-row", index)).bounds();
    let part = if lower { 0.75 } else { 0.25 };
    point(row.center().x, row.top() + row.size.height * part)
}

#[gpui_kit::test]
fn a_currency_is_dragged_to_another_place(cx: &mut TestAppContext) {
    let page = Page::new(cx);
    let drag = |cx: &mut TestAppContext, from: usize, to: usize, lower: bool| {
        act(cx, page.window, |window, cx| {
            let start = window.find(("currency-row", from)).bounds().center();
            window.drag(start, half_of(window, to, lower), cx);
        });
    };
    drag(cx, 0, 2, true);
    assert_eq!(page.list(), ["EUR", "BTC", "USD"], "to the end");
    drag(cx, 2, 0, false);
    assert_eq!(page.list(), ["USD", "EUR", "BTC"], "to the top");
    drag(cx, 0, 1, true);
    assert_eq!(page.list(), ["EUR", "USD", "BTC"], "down by one");
    // It is selected, and the keys go on with it.
    page.press(cx, "alt-end");
    assert_eq!(page.list(), ["EUR", "BTC", "USD"]);
    page.press(cx, "alt-home");
    assert_eq!(page.list(), ["USD", "EUR", "BTC"]);
    page.press(cx, "alt-home");
    // Next to itself nothing moves.
    drag(cx, 1, 0, true);
    drag(cx, 1, 2, false);
    drag(cx, 1, 1, true);
    assert_eq!(page.list(), ["USD", "EUR", "BTC"]);
}

#[gpui_kit::test]
fn a_line_shows_where_a_dragged_currency_lands(cx: &mut TestAppContext) {
    let page = Page::new(cx);
    let held = Some(MouseButton::Left);
    let mark = |cx: &mut TestAppContext| {
        let mut place = None;
        act(cx, page.window, |window, _| {
            let mark = window.try_find("currency-drop-mark");
            place = mark.map(|mark| mark.bounds().center().y);
        });
        place
    };
    let mut rows = Vec::new();
    act(cx, page.window, |window, cx| {
        rows.extend((0..3_usize).map(|index| window.find(("currency-row", index)).bounds()));
        let start = rows[0].center();
        window.pointer_move(start, None, cx);
        window.pointer_down(start, MouseButton::Left, cx);
        window.pointer_move(start + point(px(9.0), px(0.0)), held, cx);
    });
    assert_eq!(mark(cx), None, "it stays there");
    let over = |cx: &mut TestAppContext, index: usize, lower: bool| {
        act(cx, page.window, |window, cx| {
            window.pointer_move(half_of(window, index, lower), held, cx);
        });
    };
    over(cx, 1, false);
    assert_eq!(mark(cx), None, "nor does it move before the next one");
    over(cx, 1, true);
    assert_eq!(mark(cx), Some(rows[2].top()));
    over(cx, 2, true);
    assert_eq!(mark(cx), Some(rows[2].bottom()));
    act(cx, page.window, |window, _| {
        for (index, before) in rows.iter().enumerate() {
            let now = window.find(("currency-row", index)).bounds();
            assert_eq!(now, *before, "the line moves nothing");
        }
    });
    // Outside the list there is no place, and letting go there changes nothing.
    let outside = point(rows[0].center().x, px(2.0));
    act(cx, page.window, |window, cx| {
        window.pointer_move(outside, held, cx);
    });
    assert_eq!(mark(cx), None);
    act(cx, page.window, |window, cx| {
        window.pointer_up(outside, MouseButton::Left, cx);
    });
    over(cx, 2, true);
    assert_eq!(mark(cx), None, "nothing is dragged any more");
    assert_eq!(page.list(), ["USD", "EUR", "BTC"]);
}

/// Dragged on the page, read from the file as the next start does, and shown in the palette.
#[gpui_kit::test]
fn the_order_is_kept_on_disk_and_the_palette_follows_it(cx: &mut TestAppContext) {
    let page = Page::new(cx);
    page.app
        .services
        .settings
        .set_value("currency.download_rates", true)
        .unwrap();
    act(cx, page.window, |window, cx| {
        let start = window.find(("currency-row", 2_usize)).bounds().center();
        window.drag(start, half_of(window, 0, false), cx);
    });
    let order = ["BTC", "USD", "EUR"];
    assert_eq!(page.list(), order);

    // The application does this half a second after the last change, see `services::saving`.
    page.app.services.settings.save().unwrap();
    let stored = SettingsStore::open(&page.app.services.paths).unwrap();
    stored.register::<CurrencySettings>();
    assert_eq!(stored.get::<CurrencySettings>().currencies, order);

    let mut view = None;
    let window = cx.open_window(size(px(750.0), px(480.0)), |window, cx| {
        let palette = cx.new(|cx| PaletteView::new(window, cx));
        view = Some(palette.clone());
        Root::new(palette, window, cx)
    });
    let (view, window) = (view.unwrap(), window.into());
    act(cx, window, |window, cx| {
        view.update(cx, |view, cx| view.set_query("10 uah", window, cx));
    });
    let mut shown = Vec::new();
    settle(cx, "the amounts", |cx| {
        shown = view.read_with(cx, |view, _| {
            let ids = view.rows().map(|row| row.id.to_string());
            ids.filter_map(|id| Some(id.strip_prefix("currency:to:")?.to_owned()))
                .collect()
        });
        shown.len() == 3
    });
    assert_eq!(shown, order);
}

#[gpui_kit::test]
fn a_right_click_on_a_currency_and_on_the_setting(cx: &mut TestAppContext) {
    let page = Page::new(cx);
    let menus = Menus(page.window);
    menus.check(
        cx,
        ("currency-row", 0_usize),
        &["Move Down", "Move to Bottom", "Remove"],
    );
    menus.check(
        cx,
        ("currency-row", 1_usize),
        &[
            "Move Up",
            "Move Down",
            "Move to Top",
            "Move to Bottom",
            "Remove",
        ],
    );
    let of_the_last = ["Move Up", "Move to Top", "Remove"];
    menus.check(cx, ("currency-row", 2_usize), &of_the_last);
    menus.check_keys(cx, &of_the_last);
    menus.take(cx, ("currency-row", 2_usize), "Move to Top");
    assert_eq!(page.list(), ["BTC", "USD", "EUR"]);
    menus.take(cx, ("currency-row", 0_usize), "Move to Bottom");
    assert_eq!(page.list(), ["USD", "EUR", "BTC"]);
    menus.take(cx, ("currency-row", 2_usize), "Move Up");
    assert_eq!(page.list(), ["USD", "BTC", "EUR"]);
    menus.take(cx, ("currency-row", 0_usize), "Move Down");
    assert_eq!(page.list(), ["BTC", "USD", "EUR"]);
    menus.take(cx, ("currency-row", 1_usize), "Remove");
    assert_eq!(page.list(), ["BTC", "EUR"]);
    // The setting around the list has what the button below it does.
    let mut title = None;
    act(cx, page.window, |window, _| {
        let row = window.find("setting-currency.currencies").bounds();
        title = Some(row.origin + gpui_kit::point(px(24.0), px(16.0)));
    });
    menus.right_click_at(cx, title.unwrap());
    assert_eq!(menus.items(cx), ["Reset to USD, EUR, BTC"]);
    menus.choose(cx, "Reset to USD, EUR, BTC");
    assert_eq!(page.list(), ["USD", "EUR", "BTC"]);
}

#[gpui_kit::test]
fn an_entry_written_by_hand_that_is_no_currency_says_so(cx: &mut TestAppContext) {
    let page = Page::new(cx);
    let list = ["EURO", "doubloon", "\u{20ac}"].map(str::to_owned).to_vec();
    let settings = page.app.services.settings.clone();
    settings
        .set_value("currency.currencies", Value::from(list))
        .unwrap();
    assert!(page.shows(cx, "Euro, EUR"));
    assert!(page.shows(cx, "doubloon. Not a known currency"));
    assert!(page.shows(cx, "Euro. Already in the list"));
    for _ in 0..3 {
        page.click(cx, ("remove-currency", 0_usize));
    }
    assert!(page.list().is_empty());
    page.add(cx, "euro");
    assert_eq!(page.list(), ["EUR"]);
}

#[gpui_kit::test]
fn the_settings_name_the_sources_and_fetch_when_asked(cx: &mut TestAppContext) {
    let page = Page::new(cx);
    for credit in [
        "Exchange rates: Frankfurter (frankfurter.dev)",
        "Rates By Exchange Rate API",
        "Source: European Central Bank",
        "Data provided by CoinLore",
    ] {
        assert!(page.shows(cx, credit), "{credit}");
    }
    assert!(page.shows(cx, "Not fetched yet"));
    page.click(cx, "fetch-rates");
    assert_eq!(page.app.rates.count(), 0, "not while it is off");
    page.click(cx, "currency.download_rates");
    assert_eq!(page.app.rates.count(), 0, "switching it on asks nobody");
    page.click(cx, "fetch-rates");
    settle(cx, "fetching", |cx| {
        page.shows(cx, "Rates of 27 Dec, fetched 17:00")
    });
    settle(cx, "fetching", |cx| {
        page.shows(cx, "Prices of 16:53, fetched 17:00")
    });
    assert_eq!(page.app.rates.count(), 2);
    page.click(cx, "fetch-rates");
    assert!(page.shows(cx, "Nothing to do"));
    assert_eq!(page.app.rates.count(), 0);
    page.app.rates.go_offline();
    page.app.rate_clock.wait(120);
    page.click(cx, "fetch-rates");
    settle(cx, "failing", |cx| {
        page.shows(cx, "Not updated. No route to host.")
    });

    let menus = Menus(page.window);
    menus.check(cx, ("rate-source", 1_usize), &["Open Website"]);
    menus.take(cx, ("rate-source", 1_usize), "Open Website");
    settle(cx, "opening the website", |_| {
        let opened = page.app.opened.list();
        opened.iter().any(|it| it.contains("exchangerate-api.com"))
    });
}

#[gpui_kit::test]
fn the_palette_finds_the_settings(cx: &mut TestAppContext) {
    let stand = Stand::usual(cx);
    for (text, id) in [
        ("exchange rates", "setting:currency.download_rates"),
        ("convert into", "setting:currency.currencies"),
        ("bitcoin", "setting:currency.currencies"),
        ("convert amounts", "setting:currency.show_in_palette"),
    ] {
        stand.type_text(cx, text);
        assert!(stand.rows(cx).iter().any(|row| row.id == id), "{text}");
    }
}
