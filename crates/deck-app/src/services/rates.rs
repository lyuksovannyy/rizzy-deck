//! Exchange rates for the calculator: fetched once in a while, kept in a file with their date.

use super::spawn;
use super::state::lock;
use deck_core::fs;
use deck_math::RateTable;
use deck_palette::providers::Fetch;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The reference rates of the European Central Bank, which come out once every working day. They
/// need no account, and the request says nothing about what is converted.
const ADDRESS: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
/// Rates that were fetched longer ago are fetched again.
const OLD_AFTER: Duration = Duration::from_secs(12 * 60 * 60);
/// How long after a failure the next request may be made.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The rates of a day, as the file keeps them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Rates {
    /// The day they are of, such as "2026-12-24".
    date: String,
    /// When they were fetched, in seconds since 1970.
    fetched: u64,
    /// What a euro buys, by the code of the currency.
    euro: BTreeMap<String, f64>,
}

impl Rates {
    fn is_old(&self, now: u64) -> bool {
        // A clock that was set back must not make them last for ever.
        now.abs_diff(self.fetched) > OLD_AFTER.as_secs()
    }
}

#[derive(Default)]
struct State {
    rates: Option<Rates>,
    /// Whether the file was read.
    is_open: bool,
    is_fetching: bool,
    failed: Option<(Instant, String)>,
}

/// How it stands with the rates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Standing {
    /// There are some, of this day.
    Of(String),
    /// They are on their way.
    Fetching,
    /// They could not be fetched.
    Failed(String),
}

/// The source of the rates. Clones share it.
#[derive(Clone)]
pub(super) struct ExchangeRates {
    file: PathBuf,
    fetch: Option<Arc<dyn Fetch>>,
    state: Arc<Mutex<State>>,
}

impl ExchangeRates {
    /// Rates that are kept in `file` and come through `fetch`. Nothing is read or fetched before
    /// [`Self::refresh`].
    pub fn new(file: PathBuf, fetch: Option<Arc<dyn Fetch>>) -> Self {
        Self {
            file,
            fetch,
            state: Arc::default(),
        }
    }

    /// The rates there are.
    pub fn table(&self) -> Option<RateTable> {
        let state = lock(&self.state);
        let rates = state.rates.as_ref()?;
        let euro = rates.euro.iter().map(|(code, rate)| (code.as_str(), *rate));
        Some(RateTable::new("EUR", euro))
    }

    pub fn standing(&self) -> Standing {
        let state = lock(&self.state);
        match (&state.rates, &state.failed) {
            (Some(rates), _) => Standing::Of(rates.date.clone()),
            (None, Some((_, error))) if !state.is_fetching => Standing::Failed(error.clone()),
            (None, _) => Standing::Fetching,
        }
    }

    /// Reads the file the first time, and fetches new rates on a thread of its own if there are none
    /// or they are old. Returns at once; `changed` is called when they have come, or will not.
    pub fn refresh(&self, changed: impl FnOnce() + Send + 'static) {
        let mut state = lock(&self.state);
        if !state.is_open {
            state.is_open = true;
            match fs::load_json::<Rates>(&self.file) {
                Ok(rates) => state.rates = Some(rates),
                Err(error) if error.is_not_found() => {}
                // It can be fetched again.
                Err(error) => log::warn!("{error}"),
            }
        }
        let is_fresh = (state.rates.as_ref()).is_some_and(|rates| !rates.is_old(now()));
        let has_just_failed =
            (state.failed.as_ref()).is_some_and(|(at, _)| at.elapsed() < RETRY_AFTER);
        if is_fresh || state.is_fetching || has_just_failed {
            return;
        }
        state.is_fetching = true;
        drop(state);
        let this = self.clone();
        let spawned = spawn("exchange rates", move || {
            let result = this.load();
            this.finish(result);
            changed();
        });
        if let Err(error) = spawned {
            self.finish(Err(error.to_string()));
        }
    }

    fn load(&self) -> Result<Rates, String> {
        let fetch = self.fetch.as_ref().ok_or("there is no network")?;
        let text = fetch.get(ADDRESS).map_err(|error| error.to_string())?;
        let rates = parse(&text, now()).ok_or("the answer has no rates in it")?;
        if let Err(error) = fs::save_json(&self.file, &rates) {
            log::warn!("the exchange rates are not kept: {error}");
        }
        Ok(rates)
    }

    fn finish(&self, result: Result<Rates, String>) {
        let mut state = lock(&self.state);
        state.is_fetching = false;
        match result {
            Ok(rates) => {
                log::info!("exchange rates of {} are in use", rates.date);
                state.rates = Some(rates);
                state.failed = None;
            }
            Err(error) => {
                log::warn!("no new exchange rates: {error}");
                state.failed = Some((Instant::now(), error));
            }
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// The value of an attribute in a tag, in either kind of quotes.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = tag.split_once(&format!(" {name}="))?;
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest[1..].split_once(quote).map(|(value, _)| value)
}

/// Reads the bank's file, which is a list of `<Cube currency='USD' rate='1.0695'/>` in a
/// `<Cube time='2026-12-24'>`.
fn parse(text: &str, fetched: u64) -> Option<Rates> {
    let mut date = None;
    let mut euro = BTreeMap::new();
    for tag in text.split('<').filter(|tag| tag.starts_with("Cube")) {
        date = date.or_else(|| attribute(tag, "time"));
        let rate = attribute(tag, "rate").and_then(|rate| rate.parse::<f64>().ok());
        if let (Some(code), Some(rate)) = (attribute(tag, "currency"), rate)
            && rate.is_finite()
            && rate > 0.0
        {
            euro.insert(code.to_owned(), rate);
        }
    }
    Some(Rates {
        date: date?.to_owned(),
        fetched,
        euro,
    })
    .filter(|rates| !rates.euro.is_empty())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use deck_core::flume;
    use deck_math::RateProvider as _;
    use deck_palette::providers::FetchError;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ANSWER: &str = "<?xml version=\"1.0\"?><gesmes:Envelope><Cube>\
        <Cube time='2026-12-24'><Cube currency='USD' rate='1.25'/>\
        <Cube currency=\"GBP\" rate=\"0.8\"/><Cube currency='XXX' rate='none'/>\
        </Cube></Cube></gesmes:Envelope>";

    /// Answers with the rates above, or with an error, and counts.
    #[derive(Default)]
    pub struct Bank {
        pub is_down: bool,
        pub asked: AtomicUsize,
    }

    impl Bank {
        pub fn asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }
    }

    impl Fetch for Bank {
        fn get(&self, url: &str) -> Result<String, FetchError> {
            assert_eq!(url, ADDRESS);
            self.asked.fetch_add(1, Ordering::SeqCst);
            match self.is_down {
                true => Err(FetchError::Request("no route to host".into())),
                false => Ok(ANSWER.into()),
            }
        }
    }

    fn refreshed(rates: &ExchangeRates) {
        let (done, finished) = flume::bounded(1);
        rates.refresh(move || {
            let _ = done.send(());
        });
        // An error means that there was nothing to do.
        let _ = finished.recv_timeout(Duration::from_secs(20));
    }

    #[test]
    fn rates_are_fetched_once_and_kept() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("cache/rates.json");
        let bank = Arc::new(Bank::default());
        let rates = ExchangeRates::new(file.clone(), Some(bank.clone()));
        assert!(rates.table().is_none());
        assert_eq!(bank.asked(), 0, "nobody needs them yet");
        refreshed(&rates);
        refreshed(&rates);
        assert_eq!(bank.asked(), 1);
        assert_eq!(rates.standing(), Standing::Of("2026-12-24".into()));
        let rate = rates.table().unwrap().rate("USD", "GBP").unwrap();
        assert!((rate - 0.64).abs() < 1e-9);

        // Another run has them without asking, until they are old.
        let again = ExchangeRates::new(file.clone(), Some(bank.clone()));
        refreshed(&again);
        assert_eq!(again.standing(), Standing::Of("2026-12-24".into()));
        assert_eq!(bank.asked(), 1);
        let mut old: Rates = fs::load_json(&file).unwrap();
        old.fetched -= 2 * OLD_AFTER.as_secs();
        fs::save_json(&file, &old).unwrap();
        refreshed(&ExchangeRates::new(file, Some(bank.clone())));
        assert_eq!(bank.asked(), 2);
    }

    #[test]
    fn a_failure_is_told_and_not_repeated_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let bank = Arc::new(Bank {
            is_down: true,
            ..Bank::default()
        });
        let file = folder.path().join("rates.json");
        let rates = ExchangeRates::new(file.clone(), Some(bank.clone()));
        refreshed(&rates);
        refreshed(&rates);
        assert_eq!(bank.asked(), 1);
        assert_eq!(
            rates.standing(),
            Standing::Failed("no route to host".into())
        );
        assert!(!file.exists());
    }

    #[test]
    fn other_answers_are_not_rates() {
        assert_eq!(parse("<html>Not found</html>", 0), None);
        assert_eq!(parse("<Cube time='2026-12-24'></Cube>", 0), None);
        assert_eq!(parse(ANSWER, 7).unwrap().euro.len(), 2);
    }
}
