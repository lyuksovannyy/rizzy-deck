use super::fake::{COIN_LORE, ECB, EXCHANGE_RATE_API, FRANKFURTER, NOW, TestClock, World};
use super::*;
use deck_core::flume;
use deck_math::convert_all;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

struct Stand {
    rates: ExchangeRates,
    world: Arc<World>,
    clock: Arc<TestClock>,
    folder: tempfile::TempDir,
    is_allowed: Arc<AtomicBool>,
}

impl Stand {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (world, clock) = (Arc::new(World::default()), TestClock::new());
        let file = folder.path().join("cache/rates.json");
        let is_allowed = Arc::new(AtomicBool::new(true));
        let rates = Self::rates(file, &world, &clock, &is_allowed);
        Self {
            rates,
            world,
            clock,
            folder,
            is_allowed,
        }
    }

    fn rates(
        file: PathBuf,
        world: &Arc<World>,
        clock: &Arc<TestClock>,
        is_allowed: &Arc<AtomicBool>,
    ) -> ExchangeRates {
        let is_allowed = is_allowed.clone();
        let may_download = Arc::new(move || is_allowed.load(Ordering::SeqCst));
        ExchangeRates::new(file, Some(world.clone()), clock.clone(), may_download)
    }

    /// The application started again.
    fn restarted(self) -> Self {
        let file = self.rates.file.clone();
        let rates = Self::rates(file, &self.world, &self.clock, &self.is_allowed);
        Self { rates, ..self }
    }

    /// Refreshes, waits until it is done and returns who was asked.
    fn refresh(&self, coins: bool) -> Vec<Source> {
        let (done, finished) = flume::unbounded();
        self.rates.refresh(coins, move || {
            let _ = done.send(());
        });
        // Ends when every thread is done with `changed`, at once if there was nothing to do.
        while finished.recv_timeout(Duration::from_secs(20)).is_ok() {}
        assert!(!self.rates.is_fetching());
        self.world.asked()
    }

    fn quote(&self, from: &str, to: &str) -> Quote {
        let quote = self.rates.book().0.quote(from, to);
        quote.unwrap_or_else(|| panic!("no rate from {from} to {to}"))
    }

    fn note(&self, from: &str, to: &str) -> String {
        let is_coin = |code: &str| Currency::find(code).unwrap().is_crypto();
        let quote = self.quote(from, to);
        self.rates.note(&quote, is_coin(from) || is_coin(to))
    }
}

fn is_close(one: f64, other: f64) -> bool {
    (one / other - 1.0).abs() < 1e-9
}

const HOUR: u64 = 3600;

#[test]
fn rates_are_fetched_once_and_kept() {
    let stand = Stand::new();
    assert_eq!(*stand.rates.book().0, Book::default());
    assert_eq!(stand.world.asked(), [], "nobody needs them yet");
    assert_eq!(stand.refresh(false), [Source::Frankfurter]);
    assert_eq!(stand.refresh(false), []);
    assert_eq!(stand.rates.standing(), Standing::Ready);
    // 50 hryvnias and 1.25 dollars to the euro.
    let quote = stand.quote("USD", "UAH");
    assert!(is_close(quote.rate, 40.0), "{quote:?}");
    assert_eq!(quote.sources, ["frankfurter"]);

    // Another run has them without asking, until they are old.
    let stand = stand.restarted();
    assert_eq!(stand.refresh(false), []);
    assert_eq!(stand.quote("USD", "UAH"), quote);
    stand.clock.wait(11 * HOUR);
    assert_eq!(stand.refresh(false), []);
    stand.clock.wait(2 * HOUR);
    assert_eq!(stand.refresh(false), [Source::Frankfurter]);
}

#[test]
fn prices_of_coins_have_a_schedule_of_their_own() {
    let stand = Stand::new();
    let both = [Source::Frankfurter, Source::CoinLore];
    assert_eq!(stand.refresh(true), both);
    assert_eq!(stand.refresh(true), []);
    stand.clock.wait(16 * 60);
    assert_eq!(stand.refresh(false), [], "nobody converts any");
    assert_eq!(stand.refresh(true), [Source::CoinLore]);

    let quote = stand.quote("BTC", "USD");
    assert!(is_close(quote.rate, 50_000.0), "{quote:?}");
    assert_eq!(quote.as_of, time("2026-12-27T15:53:01Z").map(AsOf::Time));
    // Through the dollar: 50,000 dollars at 40 hryvnias, as old as the older rate.
    let quote = stand.quote("BTC", "UAH");
    assert!(is_close(quote.rate, 2_000_000.0), "{quote:?}");
    assert_eq!(quote.as_of, date("2026-12-27").map(AsOf::Day));
    assert_eq!(quote.sources, ["coin_lore", "frankfurter"]);
    // Only the daily table has it.
    assert_eq!(stand.quote("USD", "POL").sources, ["frankfurter"]);
}

#[test]
fn the_next_source_helps_out() {
    let stand = Stand::new();
    stand.world.fail(Source::Frankfurter);
    let first_two = [Source::Frankfurter, Source::ExchangeRateApi];
    assert_eq!(stand.refresh(false), first_two);
    let quote = stand.quote("USD", "UAH");
    assert_eq!(
        (quote.rate, quote.sources),
        (41.0, vec!["exchange_rate_api"])
    );
    let credits = credits_of(&["exchange_rate_api"]);
    assert_eq!(credits[0].text, "Rates By Exchange Rate API");
    assert!(credits[0].is_required);
    assert_eq!(stand.note("USD", "UAH"), "Rate of 27 Dec");
    // It fills in, but the first one is tried again, later and later.
    assert_eq!(stand.refresh(false), []);
    stand.clock.wait(61);
    assert_eq!(stand.refresh(false), [Source::Frankfurter]);
    stand.clock.wait(61);
    assert_eq!(stand.refresh(false), []);
    stand.clock.wait(60);
    assert_eq!(stand.refresh(false), [Source::Frankfurter]);
    stand.world.mend();
    stand.clock.wait(4 * 60);
    assert_eq!(stand.refresh(false), [Source::Frankfurter]);
    // One table for all money that is in it.
    assert!(is_close(stand.quote("USD", "UAH").rate, 40.0));
    let quote = stand.quote("USD", "KWD");
    assert_eq!(
        (quote.rate, quote.sources),
        (0.3, vec!["exchange_rate_api"])
    );

    let stand = Stand::new();
    stand.world.fail(Source::Frankfurter);
    stand.world.fail(Source::ExchangeRateApi);
    let money = [Source::Frankfurter, Source::ExchangeRateApi, Source::Ecb];
    assert_eq!(stand.refresh(false), money);
    assert!(is_close(stand.quote("USD", "GBP").rate, 0.64));
    assert_eq!(
        stand.note("USD", "GBP"),
        "Rate of 24 Dec, the last published"
    );
    assert_eq!(stand.rates.book().0.quote("USD", "UAH"), None);
}

#[test]
fn without_coin_lore_there_are_daily_prices() {
    let stand = Stand::new();
    stand.world.fail(Source::CoinLore);
    assert_eq!(stand.refresh(true), [Source::Frankfurter, Source::CoinLore]);
    let quote = stand.quote("USD", "BTC");
    assert!(is_close(quote.rate, 0.000_02), "{quote:?}");
    assert_eq!(stand.note("USD", "BTC"), "Daily price of 26 Dec");
    assert_eq!(stand.rates.book().0.quote("USD", "SHIB"), None);
    assert_eq!(stand.refresh(true), []);
    stand.clock.wait(61);
    stand.world.mend();
    assert_eq!(stand.refresh(true), [Source::CoinLore]);
    assert_eq!(stand.note("USD", "BTC"), "Price of 16:53");
    assert!(is_close(stand.quote("SHIB", "USD").rate, 0.000_004));
}

#[test]
fn a_failure_is_told_and_not_repeated_at_once() {
    let stand = Stand::new();
    for source in Source::ALL {
        stand.world.fail(source);
    }
    assert_eq!(stand.refresh(true), Source::ALL);
    assert_eq!(stand.refresh(true), []);
    let failed = Standing::Failed("no route to host".into());
    assert_eq!(stand.rates.standing(), failed);
    assert!(!stand.rates.file.exists());
    stand.clock.wait(61);
    // The one that wants to be asked once an hour is not among them.
    let again = [Source::Frankfurter, Source::Ecb, Source::CoinLore];
    assert_eq!(stand.refresh(true), again);
    stand.clock.wait(HOUR);
    assert_eq!(stand.refresh(true), Source::ALL);
    // The pauses stay at an hour, however long it lasts.
    for _ in 0..20 {
        stand.clock.wait(HOUR + 1);
        assert_eq!(stand.refresh(true), Source::ALL);
    }
}

/// What the button in the settings does. Returns who was asked, or `None` if nobody had to be.
fn fetch_now(stand: &Stand) -> Option<Vec<Source>> {
    let (done, finished) = flume::unbounded();
    let started = stand.rates.fetch_now(move || {
        let _ = done.send(());
    });
    while finished.recv_timeout(Duration::from_secs(20)).is_ok() {}
    let asked = stand.world.asked();
    assert_eq!(asked.is_empty(), started == FetchNow::NotNeeded);
    (!asked.is_empty()).then_some(asked)
}

#[test]
fn the_user_may_ask_for_new_rates_but_not_without_end() {
    let stand = Stand::new();
    let both = Some(vec![Source::Frankfurter, Source::CoinLore]);
    assert_eq!(fetch_now(&stand), both);
    assert_eq!(fetch_now(&stand), None, "they came a moment ago");
    stand.clock.wait(61);
    assert_eq!(fetch_now(&stand), both, "although they are not old");

    // After a failure the pause of the application does not count, but one of a source does.
    stand.world.go_offline();
    stand.clock.wait(61);
    assert_eq!(fetch_now(&stand), Some(Source::ALL.to_vec()));
    assert_eq!(fetch_now(&stand), None);
    stand.clock.wait(11);
    let again = Some(vec![Source::Frankfurter, Source::Ecb, Source::CoinLore]);
    assert_eq!(
        fetch_now(&stand),
        again,
        "ExchangeRate-API not twice an hour"
    );
    stand.world.mend();
    let refused = FetchError::Status(TOO_MANY_REQUESTS);
    stand.world.fail_with(Source::CoinLore, refused);
    stand.clock.wait(11);
    assert_eq!(fetch_now(&stand), both);
    stand.clock.wait(10 * 60);
    assert_eq!(fetch_now(&stand), Some(vec![Source::Frankfurter]));
}

#[test]
fn the_rates_of_the_next_source_are_not_fetched_twice_an_hour() {
    let stand = Stand::new();
    stand.world.lose_the_first();
    let first_two = Some(vec![Source::Frankfurter, Source::ExchangeRateApi]);
    let with_coins = Some(vec![
        Source::Frankfurter,
        Source::ExchangeRateApi,
        Source::CoinLore,
    ]);
    assert_eq!(fetch_now(&stand), with_coins);
    stand.clock.wait(30 * 60);
    let without = Some(vec![Source::Frankfurter, Source::CoinLore]);
    assert_eq!(fetch_now(&stand), without);
    stand.clock.wait(31 * 60);
    stand.refresh(true);
    stand.clock.wait(30);
    assert_eq!(fetch_now(&stand), first_two);
}

#[test]
fn the_settings_say_how_it_stands() {
    let stand = Stand::new();
    let state = |stand: &Stand| {
        let sources = stand.rates.report().sources.into_iter();
        sources
            .map(|source| (source.state, source.problem))
            .collect::<Vec<_>>()
    };
    let nothing = |text: &str| (text.to_owned(), None);
    assert_eq!(
        state(&stand),
        [
            nothing("Not fetched yet"),
            nothing("Not needed so far"),
            nothing("Not needed so far"),
            nothing("Not fetched yet"),
        ]
    );
    stand.refresh(true);
    assert_eq!(state(&stand)[0], nothing("Rates of 27 Dec, fetched 17:00"));
    assert_eq!(state(&stand)[3], nothing("Prices of 16:53, fetched 17:00"));

    // From the file as well, and with what went wrong since.
    let stand = stand.restarted();
    stand
        .world
        .fail_with(Source::CoinLore, FetchError::Status(TOO_MANY_REQUESTS));
    stand.world.fail(Source::Frankfurter);
    stand.clock.wait(24 * HOUR);
    assert_eq!(
        state(&stand)[0],
        nothing("Rates of 27 Dec, fetched 27 Dec, 17:00")
    );
    stand.refresh(true);
    let problems: Vec<_> = state(&stand)
        .into_iter()
        .map(|(_, problem)| problem)
        .collect();
    assert_eq!(
        problems[0].as_deref(),
        Some("Not updated. No route to host.")
    );
    assert_eq!(problems[1], None);
    assert_eq!(
        problems[3].as_deref(),
        Some("It was asked too often. Not asked again before 17:20.")
    );
    let find = |code: &str| Currency::find(code).unwrap();
    assert_eq!(
        stand.rates.why_missing(find("KWD")),
        "The rates could not be updated. No route to host."
    );
    stand.world.mend();
    stand.clock.wait(HOUR);
    stand.refresh(true);
    let why = stand.rates.why_missing(find("QNT"));
    assert_eq!(why, "None of the sources publishes it now");
}

#[test]
fn offline_the_last_rates_are_used_with_their_age() {
    let stand = Stand::new();
    stand.refresh(true);
    for source in Source::ALL {
        stand.world.fail(source);
    }
    stand.clock.wait(8 * 24 * HOUR);
    let stand = stand.restarted();
    stand.refresh(true);
    assert_eq!(stand.rates.standing(), Standing::Ready);
    assert!(is_close(stand.quote("USD", "UAH").rate, 40.0));
    let note = stand.note("USD", "UAH");
    assert_eq!(note, "Rate of 27 Dec 2026, could not be updated");
    let note = stand.note("BTC", "USD");
    assert_eq!(note, "Price of 27 Dec 2026, 16:53, could not be updated");
}

#[test]
fn old_rates_are_not_the_last_ones_while_newer_ones_are_on_their_way() {
    let stand = Stand::new();
    stand.refresh(true);
    stand.clock.wait(7 * 24 * HOUR);
    let stand = stand.restarted();
    stand.world.hold(true);
    let (done, finished) = flume::unbounded();
    stand.rates.refresh(true, move || {
        let _ = done.send(());
    });
    assert_eq!(stand.note("USD", "UAH"), "Rate of 27 Dec 2026, updating");
    assert_eq!(
        stand.note("BTC", "USD"),
        "Price of 27 Dec 2026, 16:53, updating"
    );
    stand.world.hold(false);
    while finished.recv_timeout(Duration::from_secs(20)).is_ok() {}
    // The source was asked now, and these are what it has.
    assert_eq!(
        stand.note("USD", "UAH"),
        "Rate of 27 Dec 2026, the last published"
    );
}

#[test]
fn who_forbids_it_meanwhile_stops_the_next_request() {
    let stand = Stand::new();
    stand.world.go_offline();
    stand.world.hold(true);
    let (done, finished) = flume::unbounded();
    stand.rates.refresh(false, move || {
        let _ = done.send(());
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !stand.world.is_waiting() {
        assert!(std::time::Instant::now() < deadline, "nobody is asked");
        std::thread::sleep(Duration::from_millis(1));
    }
    stand.is_allowed.store(false, Ordering::SeqCst);
    stand.world.hold(false);
    while finished.recv_timeout(Duration::from_secs(20)).is_ok() {}
    assert_eq!(stand.world.asked(), [Source::Frankfurter]);
    assert!(!stand.rates.is_fetching());
    // Allowed again, the others help out.
    stand.is_allowed.store(true, Ordering::SeqCst);
    let others = [Source::ExchangeRateApi, Source::Ecb];
    assert_eq!(stand.refresh(false), others);
}

#[test]
fn who_was_asked_too_often_is_left_alone_even_after_a_restart() {
    let stand = Stand::new();
    let refused = FetchError::Status(TOO_MANY_REQUESTS);
    stand.world.fail_with(Source::Frankfurter, refused);
    stand.refresh(false);
    stand.world.mend();
    let stand = stand.restarted();
    stand.clock.wait(19 * 60);
    assert_eq!(stand.refresh(false), []);
    stand.clock.wait(2 * 60);
    assert_eq!(stand.refresh(false), [Source::Frankfurter]);
    let kept = std::fs::read_to_string(&stand.rates.file).unwrap();
    assert!(!kept.contains("refused"), "{kept}");
}

#[test]
fn a_clock_that_was_set_back_stops_nothing() {
    let stand = Stand::new();
    stand.world.fail(Source::CoinLore);
    stand.refresh(true);
    stand.clock.set_back(24 * 3600);
    assert_eq!(stand.refresh(true), [Source::Frankfurter, Source::CoinLore]);
}

#[test]
fn the_file_of_former_versions_still_counts() {
    let stand = Stand::new();
    let file = stand.folder.path().join("cache/rates.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // As the version before wrote it, an hour ago.
    let fetched = NOW - 3600;
    let former = format!(
        "{{\n  \"date\": \"2026-12-24\",\n  \"fetched\": {fetched},\n  \
         \"euro\": {{\n    \"GBP\": 0.8,\n    \"USD\": 1.25\n  }}\n}}\n"
    );
    std::fs::write(&file, former).unwrap();
    for source in Source::ALL {
        stand.world.fail(source);
    }
    // It has few currencies, so better sources are asked although it is new, but the bank is not.
    let asked = [Source::Frankfurter, Source::ExchangeRateApi];
    assert_eq!(stand.refresh(false), asked);
    let quote = stand.quote("USD", "GBP");
    assert!(is_close(quote.rate, 0.64), "{quote:?}");
    assert_eq!(quote.as_of, date("2026-12-24").map(AsOf::Day));
    assert_eq!(quote.sources, ["ecb"]);

    // One that cannot be read is fetched again.
    std::fs::write(&file, "{ \"date\": 5 }").unwrap();
    stand.world.mend();
    let stand = stand.restarted();
    assert_eq!(stand.refresh(false), [Source::Frankfurter]);
    assert_eq!(stand.rates.standing(), Standing::Ready);
}

#[test]
fn an_older_table_only_fills_gaps() {
    let read = |source: Source, text, fetched| (source, source.read(text, fetched).unwrap());
    let now = NOW as u64;
    let tables = BTreeMap::from([
        read(Source::Frankfurter, FRANKFURTER, now - 3 * MONEY_LASTS),
        read(Source::ExchangeRateApi, EXCHANGE_RATE_API, now),
        read(Source::CoinLore, COIN_LORE, now - 30 * 24 * HOUR),
    ]);
    let book = Book::new(&tables);
    assert_eq!(book.quote("USD", "UAH").unwrap().rate, 41.0);
    assert_eq!(book.quote("USD", "AED").unwrap().sources, ["frankfurter"]);
    // Of the prices, the newer one counts.
    let tether = book.quote("USD", "USDT").unwrap();
    assert_eq!(tether.sources, ["frankfurter"], "{tether:?}");
}

#[test]
fn answers_are_read_as_they_are() {
    let now = NOW as u64;
    let day = |day: &str| AsOf::Day(date(day).unwrap());
    let table = Source::Frankfurter.read(FRANKFURTER, now).unwrap();
    let rate = |code: &str| table.per_dollar[code];
    assert!(is_close(rate("EUR").rate, 0.8));
    // Dated the 28th on the 27th.
    assert_eq!(rate("EUR").as_of, day("2026-12-27"));
    assert_eq!(rate("SDG").as_of, day("2026-12-25"));
    assert_eq!(rate("BTC").as_of, day("2026-12-26"));
    for unknown in ["XAU", "ANG", "USD"] {
        assert!(!table.per_dollar.contains_key(unknown), "{unknown}");
    }

    let table = (Source::ExchangeRateApi.read(EXCHANGE_RATE_API, now)).unwrap();
    assert_eq!(table.per_dollar["JPY"].rate, 128.5);
    assert_eq!(table.per_dollar["JPY"].as_of, day("2026-12-27"));
    assert!(!table.per_dollar.contains_key("KID"));

    let table = Source::CoinLore.read(COIN_LORE, now).unwrap();
    // The larger one of two with this code.
    assert!(is_close(table.per_dollar["BTC"].rate, 0.000_02));
    assert!(table.per_dollar.contains_key("USDE"), "it is written USDe");
    // Mantle is not the Mongolian tugrik.
    assert!(!table.per_dollar.contains_key("MNT"));

    let table = Source::Ecb.read(ECB, now).unwrap();
    assert_eq!(table.per_dollar.len(), 2, "{table:?}");
}

#[test]
fn other_answers_are_not_rates() {
    for source in Source::ALL {
        for text in [
            "",
            "<html>Not found</html>",
            "[]",
            "{}",
            "null",
            "[1, {\"date\":5}]",
        ] {
            assert!(source.read(text, NOW as u64).is_err(), "{source:?} {text}");
        }
    }
    let empty = "<Cube time='2026-12-24'></Cube>";
    assert!(Source::Ecb.read(empty, 0).is_err());
    let refused = "{\"result\":\"error\",\"error-type\":\"unsupported-code\"}";
    let error = Source::ExchangeRateApi.read(refused, 0).unwrap_err();
    assert!(error.contains("unsupported-code"), "{error}");
    let nothing = "{\"data\":[{\"symbol\":\"BTC\",\"price_usd\":\"0\"}],\
        \"meta\":{\"synced_at\":\"2026-12-27T15:53:01Z\"}}";
    assert!(Source::CoinLore.read(nothing, NOW as u64).is_err());
    // Without the dollar nothing can be counted in it.
    let no_dollar = "[{\"date\":\"2026-12-27\",\"base\":\"EUR\",\"quote\":\"UAH\",\"rate\":50}]";
    assert!(Source::Frankfurter.read(no_dollar, NOW as u64).is_err());
}

#[test]
fn the_lev_has_a_fixed_rate() {
    let stand = Stand::new();
    stand.refresh(false);
    assert!(is_close(stand.quote("EUR", "BGN").rate, LEVS_PER_EURO));
}

#[test]
fn one_amount_becomes_a_list() {
    let stand = Stand::new();
    stand.refresh(true);
    let find = |code: &str| Currency::find(code).unwrap();
    let targets = [find("USD"), find("EUR"), find("BTC"), find("QNT")];
    let book = stand.rates.book().0;
    let found = convert_all(100.0, find("UAH"), &targets, &*book);
    let amounts: Vec<_> = (found.iter())
        .map(|result| result.converted.as_ref().map(|c| c.amount))
        .collect();
    assert!(is_close(amounts[0].unwrap(), 2.5));
    assert!(is_close(amounts[1].unwrap(), 2.0));
    assert!(is_close(amounts[2].unwrap(), 0.000_05));
    assert_eq!(amounts[3], None, "no source has it");
    assert!(!book.has(find("QNT")) && book.has(find("USD")));
}

#[test]
fn requests_say_nothing_about_the_user() {
    // The addresses are constants without a query, so nothing that is typed can be in them.
    for source in Source::ALL {
        assert!(source.address().starts_with("https://"));
        assert!(!source.address().contains(['?', '&', '#', '@']));
    }
    assert_eq!(rate_credits().len(), Source::ALL.len());
}
