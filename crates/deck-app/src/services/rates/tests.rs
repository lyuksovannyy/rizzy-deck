//! The fixtures have the shape that the sources answered with on 27 December 2026, with made-up numbers.

use super::*;
use deck_core::flume;
use deck_math::{DateTime, convert_all};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::time::Duration;

const FRANKFURTER: &str = include_str!("fixtures/frankfurter.json");
const EXCHANGE_RATE_API: &str = include_str!("fixtures/exchangerate-api.json");
const COIN_LORE: &str = include_str!("fixtures/coinlore.json");
const ECB: &str = include_str!("fixtures/ecb.xml");

/// 27 December 2026, 16:00 UTC.
const NOW: i64 = 1_798_387_200;

/// The source that is asked first.
pub const FIRST: Source = Source::Frankfurter;

/// A clock that tests move, in a zone an hour ahead of UTC.
pub struct TestClock(AtomicI64);

impl TestClock {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(NOW)))
    }

    pub fn wait(&self, seconds: u64) {
        self.0.fetch_add(seconds as i64, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn unix_time(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    fn local(&self, unix_time: i64) -> Option<DateTime> {
        DateTime::from_seconds(unix_time + 3600)
    }
}

/// Answers like the sources do, except those that are down, and counts.
#[derive(Default)]
pub struct World {
    down: Mutex<HashMap<Source, FetchError>>,
    asked: Mutex<Vec<Source>>,
    others: AtomicUsize,
}

impl World {
    pub fn offline() -> Self {
        let world = Self::default();
        for source in Source::ALL {
            world.fail(source);
        }
        world
    }

    pub fn fail(&self, source: Source) {
        self.fail_with(source, FetchError::Request("no route to host".into()));
    }

    fn fail_with(&self, source: Source, error: FetchError) {
        lock(&self.down).insert(source, error);
    }

    fn mend(&self) {
        lock(&self.down).clear();
    }

    /// The sources that were asked since the last call, in an order that does not depend on threads.
    pub fn asked(&self) -> Vec<Source> {
        assert_eq!(self.others.load(Ordering::SeqCst), 0, "another address");
        let mut asked = std::mem::take(&mut *lock(&self.asked));
        asked.sort();
        asked
    }
}

impl Fetch for World {
    fn get(&self, url: &str) -> Result<String, FetchError> {
        let Some(source) = Source::ALL.into_iter().find(|s| s.address() == url) else {
            self.others.fetch_add(1, Ordering::SeqCst);
            return Err(FetchError::Request("no such address".into()));
        };
        lock(&self.asked).push(source);
        if let Some(error) = lock(&self.down).get(&source) {
            return Err(error.clone());
        }
        Ok(match source {
            Source::Frankfurter => FRANKFURTER,
            Source::ExchangeRateApi => EXCHANGE_RATE_API,
            Source::Ecb => ECB,
            Source::CoinLore => COIN_LORE,
        }
        .into())
    }
}

struct Stand {
    rates: ExchangeRates,
    world: Arc<World>,
    clock: Arc<TestClock>,
    folder: tempfile::TempDir,
}

impl Stand {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (world, clock) = (Arc::new(World::default()), TestClock::new());
        let file = folder.path().join("cache/rates.json");
        let rates = ExchangeRates::new(file, Some(world.clone()), clock.clone());
        Self {
            rates,
            world,
            clock,
            folder,
        }
    }

    /// The application started again.
    fn restarted(self) -> Self {
        let file = self.rates.file.clone();
        let rates = ExchangeRates::new(file, Some(self.world.clone()), self.clock.clone());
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
    stand.clock.0.fetch_sub(24 * 3600, Ordering::SeqCst);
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
