//! Exchange rates for the calculator: whole tables from a few public sources, fetched when a conversion
//! needs them, and kept in a file with the day or time of every rate.
//!
//! | Source | What | Asked |
//! |---|---|---|
//! | [Frankfurter](https://frankfurter.dev) | Money, and the daily prices of a few crypto currencies | first, when the rates are older than [`MONEY_LASTS`] |
//! | [ExchangeRate-API](https://www.exchangerate-api.com/docs/free) | Money | when Frankfurter fails, at most once an hour |
//! | [European Central Bank](https://www.ecb.europa.eu) | Some 30 currencies | when both fail |
//! | [CoinLore](https://www.coinlore.com/cryptocurrency-data-api) | The 100 largest crypto currencies | when a crypto currency is converted and the prices are older than [`COINS_LAST`] |
//!
//! None needs a key or an account. A request always asks for the whole table, so it says nothing about what
//! is converted, and nothing of it is logged. After a failure a source is left alone for a while, longer each
//! time, and for at least [`REFUSED`] if it says that it was asked too often. Who asks for new rates in the
//! settings ([`ExchangeRates::fetch_now`]) does not wait for the pauses of the application, but for those that
//! the sources ask for.
//!
//! Everything is kept as units per US dollar. The money comes from one table, so that the rates fit each
//! other; only what it lacks is taken from another one.

use super::state::lock;
use super::{sentence, spawn};
use deck_core::bus::Bus;
use deck_core::flume::Receiver;
use deck_core::fs;
use deck_core::serde_json::{self, Value};
use deck_math::{AsOf, Clock, Currency, Date, Quote, RateProvider};
use deck_palette::providers::{Fetch, FetchError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// In seconds, as are the others. Older rates of money are fetched again.
const MONEY_LASTS: u64 = 12 * 60 * 60;
/// Older prices of crypto currencies are fetched again.
const COINS_LAST: u64 = 15 * 60;
/// The first pause after a failure. It doubles with every further one.
const PAUSE: u64 = 60;
/// The longest pause.
const LONGEST_PAUSE: u64 = 60 * 60;
/// The least pause after "too many requests". ExchangeRate-API lifts its limit after 20 minutes.
const REFUSED: u64 = 20 * 60;
const TOO_MANY_REQUESTS: u16 = 429;
/// How soon after a failure the user may ask the same source again.
const RETRY: u64 = 10;

/// The lev, which the euro replaced on 1 January 2026, per euro, for good.
const LEVS_PER_EURO: f64 = 1.95583;
const DOLLAR: &str = "USD";

/// Where rates come from, the preferred ones first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Source {
    Frankfurter,
    ExchangeRateApi,
    Ecb,
    CoinLore,
}

impl Source {
    const ALL: [Self; 4] = [
        Self::Frankfurter,
        Self::ExchangeRateApi,
        Self::Ecb,
        Self::CoinLore,
    ];

    const fn address(self) -> &'static str {
        match self {
            Self::Frankfurter => "https://api.frankfurter.dev/v2/rates",
            // The table of all currencies, counted in dollars.
            Self::ExchangeRateApi => "https://open.er-api.com/v6/latest/USD",
            Self::Ecb => "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml",
            Self::CoinLore => "https://api.coinlore.net/api/v2/tickers/",
        }
    }

    /// The id in a [`Quote`].
    const fn id(self) -> &'static str {
        match self {
            Self::Frankfurter => "frankfurter",
            Self::ExchangeRateApi => "exchange_rate_api",
            Self::Ecb => "ecb",
            Self::CoinLore => "coin_lore",
        }
    }

    const fn credit(self) -> RateCredit {
        let (text, url, is_required) = match self {
            Self::Frankfurter => (
                "Exchange rates: Frankfurter (frankfurter.dev)",
                "https://frankfurter.dev",
                false,
            ),
            Self::ExchangeRateApi => (
                "Rates By Exchange Rate API",
                "https://www.exchangerate-api.com",
                true,
            ),
            Self::Ecb => (
                "Source: European Central Bank",
                "https://www.ecb.europa.eu/stats/policy_and_exchange_rates/euro_reference_exchange_rates/html/index.en.html",
                false,
            ),
            Self::CoinLore => (
                "Data provided by CoinLore",
                "https://www.coinlore.com/",
                false,
            ),
        };
        RateCredit {
            text,
            url,
            is_required,
        }
    }

    /// What it has, for the settings.
    const fn about(self) -> &'static str {
        match self {
            Self::Frankfurter => "Money, and daily prices of some crypto currencies",
            Self::ExchangeRateApi => "Money, only when Frankfurter fails",
            Self::Ecb => "Some 30 currencies, only when both fail",
            Self::CoinLore => "Prices of crypto currencies",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Frankfurter => "Frankfurter",
            Self::ExchangeRateApi => "ExchangeRate-API",
            Self::Ecb => "European Central Bank",
            Self::CoinLore => "CoinLore",
        }
    }

    /// The pause after the first failure.
    const fn pause(self) -> u64 {
        match self {
            // "You could request once every hour and never get rate limited."
            Self::ExchangeRateApi => LONGEST_PAUSE,
            _ => PAUSE,
        }
    }

    fn read(self, text: &str, fetched: u64) -> Result<Table, String> {
        let table = match self {
            Self::Frankfurter => read_frankfurter(text, fetched),
            Self::ExchangeRateApi => read_exchange_rate_api(text, fetched)?,
            Self::Ecb => read_ecb(text, fetched),
            Self::CoinLore => read_coin_lore(text, fetched),
        };
        table
            .filter(|table| !table.per_dollar.is_empty())
            .ok_or_else(|| "the answer has no rates in it".to_owned())
    }
}

/// The name that a source of rates wants to see where its rates are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateCredit {
    /// The words, as the source gives them.
    pub text: &'static str,
    /// Where they lead.
    pub url: &'static str,
    /// Whether its terms ask for them next to every result, and not only somewhere in the application.
    pub is_required: bool,
}

/// All sources that may be asked, for the settings and an "about" page.
pub fn rate_credits() -> Vec<RateCredit> {
    Source::ALL.map(Source::credit).to_vec()
}

/// How it stands with the sources, for the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatesReport {
    /// Whether an answer is on its way.
    pub is_fetching: bool,
    /// All sources, in the order in which they are asked.
    pub sources: Vec<SourceReport>,
}

/// One of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceReport {
    /// Its name.
    pub name: &'static str,
    /// What it has.
    pub about: &'static str,
    /// The credit it wants to see, and its website.
    pub credit: RateCredit,
    /// How old its rates are and when they were fetched, or that there are none.
    pub state: String,
    /// Why there are no newer ones, if that is so.
    pub problem: Option<String>,
}

/// What came of [`ExchangeRates::fetch_now`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchNow {
    /// New rates are on their way.
    Started,
    /// Those there are came a moment ago, or a source must not be asked again so soon.
    NotNeeded,
}

/// The credits of the sources that a [`Quote`] names.
pub(super) fn credits_of(sources: &[&str]) -> Vec<RateCredit> {
    let named = Source::ALL
        .into_iter()
        .filter(|source| sources.contains(&source.id()));
    named.map(Source::credit).collect()
}

/// What is fetched together. Each goes through its sources until one answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Money,
    Coins,
}

impl Group {
    const fn sources(self) -> &'static [Source] {
        match self {
            Self::Money => &[Source::Frankfurter, Source::ExchangeRateApi, Source::Ecb],
            // Without it, the daily prices of Frankfurter are left.
            Self::Coins => &[Source::CoinLore],
        }
    }

    const fn lasts(self) -> u64 {
        match self {
            Self::Money => MONEY_LASTS,
            Self::Coins => COINS_LAST,
        }
    }
}

/// How many of a currency make a dollar.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Rate {
    rate: f64,
    #[serde(with = "stamp")]
    as_of: AsOf,
}

/// One answer of a source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Table {
    /// When it was fetched, in seconds since 1970.
    fetched: u64,
    /// By the code of the currency, without the dollar itself. Only currencies that the calculator knows.
    per_dollar: BTreeMap<String, Rate>,
}

/// The file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    tables: BTreeMap<Source, Table>,
    /// Sources that said they were asked too often, and until when they are left alone. This outlives the
    /// application, so that starting it again does not ask them again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    refused: BTreeMap<Source, u64>,
}

/// The file as versions before Frankfurter wrote it.
#[derive(Debug, Deserialize)]
struct FormerlyKept {
    /// The day the rates are of.
    date: String,
    fetched: u64,
    /// What a euro buys.
    euro: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum File {
    Current(Kept),
    Former(FormerlyKept),
}

impl From<File> for Kept {
    fn from(file: File) -> Self {
        match file {
            File::Current(kept) => kept,
            File::Former(former) => {
                let table = date(&former.date).and_then(|day| {
                    let rates = former.euro.into_iter();
                    from_base(
                        "EUR",
                        rates.map(|(code, rate)| (code, rate, day)),
                        former.fetched,
                    )
                });
                Self {
                    tables: table
                        .map(|table| (Source::Ecb, table))
                        .into_iter()
                        .collect(),
                    refused: BTreeMap::new(),
                }
            }
        }
    }
}

/// A day is kept as "2026-12-24", a time as seconds since 1970.
mod stamp {
    use super::{AsOf, date};
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Stamp {
        Time(i64),
        Day(String),
    }

    pub fn serialize<S: Serializer>(as_of: &AsOf, serializer: S) -> Result<S::Ok, S::Error> {
        let stamp = match as_of {
            AsOf::Day(day) => Stamp::Day(day.to_string()),
            AsOf::Time(seconds) => Stamp::Time(*seconds),
        };
        stamp.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<AsOf, D::Error> {
        match Stamp::deserialize(deserializer)? {
            Stamp::Time(seconds) => Ok(AsOf::Time(seconds)),
            Stamp::Day(day) => date(&day)
                .map(AsOf::Day)
                .ok_or_else(|| D::Error::custom("there is no such day")),
        }
    }
}

/// The rates in use, put together from the tables.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Book(HashMap<&'static str, (Rate, Source)>);

impl Book {
    fn new(tables: &BTreeMap<Source, Table>) -> Self {
        // The preferred table, unless its rates are a period behind the newest ones.
        let mut money: Vec<_> = (Group::Money.sources().iter())
            .filter_map(|source| Some((*source, tables.get(source)?)))
            .collect();
        let newest = money.iter().map(|(_, table)| table.fetched).max();
        let is_behind =
            |table: &Table| newest.is_some_and(|newest| newest - table.fetched > MONEY_LASTS);
        money.sort_by_key(|(source, table)| match is_behind(table) {
            false => (false, 0, *source),
            true => (true, u64::MAX - table.fetched, *source),
        });
        let mut book = HashMap::new();
        for currency in Currency::all() {
            let code = currency.code();
            let rate_in =
                |source: Source| Some((*tables.get(&source)?.per_dollar.get(code)?, source));
            let found = if currency.is_crypto() {
                let prices = [Source::CoinLore, Source::Frankfurter].into_iter();
                prices
                    .filter_map(rate_in)
                    .max_by_key(|(rate, source)| (rate.as_of, *source == Source::CoinLore))
            } else {
                money.iter().find_map(|(source, _)| rate_in(*source))
            };
            if let Some(found) = found {
                book.insert(code, found);
            }
        }
        if let Some((euro, source)) = book.get("EUR").copied() {
            let rate = euro.rate * LEVS_PER_EURO;
            book.insert("BGN", (Rate { rate, ..euro }, source));
        }
        Self(book)
    }

    /// Whether there is a rate of a currency at all.
    pub fn has(&self, currency: &Currency) -> bool {
        currency.code() == DOLLAR || self.0.contains_key(currency.code())
    }
}

impl RateProvider for Book {
    fn rate(&self, from: &str, to: &str) -> Option<f64> {
        self.quote(from, to).map(|quote| quote.rate)
    }

    fn quote(&self, from: &str, to: &str) -> Option<Quote> {
        // The dollar is what the others are counted in, so it has no age.
        let entry = |code: &str| match code {
            DOLLAR => Some((1.0, None)),
            code => self
                .0
                .get(code)
                .map(|(rate, source)| (rate.rate, Some((rate.as_of, source.id())))),
        };
        let ((from, one), (to, other)) = (entry(from)?, entry(to)?);
        let mut sources = Vec::new();
        for (_, source) in one.iter().chain(&other) {
            if !sources.contains(source) {
                sources.push(*source);
            }
        }
        Some(Quote {
            rate: to / from,
            as_of: one.iter().chain(&other).map(|(as_of, _)| *as_of).min(),
            sources,
        })
    }
}

/// Why a source is left alone.
struct Failure {
    /// How often in a row.
    count: u32,
    /// When it failed, in seconds since 1970.
    at: u64,
    /// Until when.
    until: u64,
    /// Whether it said that it was asked too often.
    is_refused: bool,
    error: String,
}

/// Who wants rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wish {
    /// A conversion, which is content with rates that are not old.
    Conversion,
    /// The user, who asked for new ones.
    User,
}

#[derive(Default)]
struct State {
    kept: Kept,
    book: Arc<Book>,
    /// Counts the changes of the book.
    revision: u64,
    /// Whether the file was read.
    is_open: bool,
    fetching: Vec<Group>,
    failures: HashMap<Source, Failure>,
    /// The latest failure.
    error: Option<String>,
}

impl State {
    fn is_fresh(&self, source: Source, lasts: u64, now: u64) -> bool {
        // A clock that was set back must not make them last for ever.
        (self.kept.tables.get(&source)).is_some_and(|table| now.abs_diff(table.fetched) <= lasts)
    }

    fn is_left_alone(&self, source: Source, wish: Wish, now: u64) -> bool {
        let Some(failure) = self.failures.get(&source) else {
            return false;
        };
        let is_paused = now < failure.until && failure.until - now <= LONGEST_PAUSE;
        // Its own pauses are the application's idea, except for those that a source asks for.
        let is_own = !failure.is_refused && source.pause() == PAUSE;
        match wish {
            Wish::User if is_own => now.abs_diff(failure.at) < RETRY,
            _ => is_paused,
        }
    }

    /// The source to ask next for a group, if any has to and may be asked. Asked again after a failure, it
    /// gives the next one.
    fn next(&self, group: Group, wish: Wish, now: u64) -> Option<Source> {
        let sources = group.sources().iter().copied();
        let mut open = sources.filter(|source| !self.is_left_alone(*source, wish, now));
        open.next().filter(|source| {
            let lasts = match wish {
                Wish::Conversion => group.lasts(),
                Wish::User => source.pause(),
            };
            !self.is_fresh(*source, lasts, now)
        })
    }

    fn read_file(&mut self, file: &PathBuf) {
        self.is_open = true;
        match fs::load_json::<File>(file) {
            Ok(kept) => {
                self.kept = kept.into();
                for (source, until) in &self.kept.refused {
                    let failure = Failure {
                        count: 1,
                        at: 0,
                        until: *until,
                        is_refused: true,
                        error: FetchError::Status(TOO_MANY_REQUESTS).to_string(),
                    };
                    self.failures.insert(*source, failure);
                }
                self.renew_book();
            }
            Err(error) if error.is_not_found() => {}
            // It can be fetched again.
            Err(error) => log::warn!("{error}"),
        }
    }

    fn renew_book(&mut self) {
        self.book = Arc::new(Book::new(&self.kept.tables));
        self.revision += 1;
    }

    /// Takes in what a source answered. Returns whether the file has to be written.
    fn take(&mut self, source: Source, answer: Result<Table, Unanswered>, now: u64) -> bool {
        match answer {
            Ok(table) => {
                log::info!("new exchange rates of {} are in use", source.id());
                self.kept.tables.insert(source, table);
                self.kept.refused.remove(&source);
                self.failures.remove(&source);
                self.renew_book();
                true
            }
            Err(Unanswered { error, is_refused }) => {
                log::warn!("no new exchange rates of {}: {error}", source.id());
                let count = self
                    .failures
                    .get(&source)
                    .map_or(0, |failure| failure.count)
                    + 1;
                let doubled = source.pause().saturating_mul(1 << (count - 1).min(16));
                let least = if is_refused { REFUSED } else { 0 };
                let until = now + doubled.min(LONGEST_PAUSE).max(least);
                self.error = Some(error.clone());
                let failure = Failure {
                    count,
                    at: now,
                    until,
                    is_refused,
                    error,
                };
                self.failures.insert(source, failure);
                if is_refused {
                    self.kept.refused.insert(source, until);
                }
                is_refused
            }
        }
    }
}

/// Why there is no table.
struct Unanswered {
    error: String,
    /// Whether the source was asked too often.
    is_refused: bool,
}

impl From<String> for Unanswered {
    fn from(error: String) -> Self {
        Self {
            error,
            is_refused: false,
        }
    }
}

/// How it stands with the rates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Standing {
    /// There are some, maybe old ones.
    Ready,
    /// There are none yet, but they are on their way.
    Fetching,
    /// They could not be fetched.
    Failed(String),
}

/// The rates of all sources. Clones share them.
#[derive(Clone)]
pub(super) struct ExchangeRates {
    file: PathBuf,
    fetch: Option<Arc<dyn Fetch>>,
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<State>>,
    changes: Bus<()>,
    /// Whether the user allows to ask the sources.
    may_download: Permission,
}

/// Asked before every request, because the answer can change while others are on their way.
pub(super) type Permission = Arc<dyn Fn() -> bool + Send + Sync>;

impl ExchangeRates {
    /// Rates that are kept in `file` and come through `fetch`, as long as `may_download` allows it. Nothing is
    /// read or fetched before [`Self::refresh`].
    pub fn new(
        file: PathBuf,
        fetch: Option<Arc<dyn Fetch>>,
        clock: Arc<dyn Clock>,
        may_download: Permission,
    ) -> Self {
        Self {
            file,
            fetch,
            clock,
            state: Arc::default(),
            changes: Bus::new(),
            may_download,
        }
    }

    /// Tells each time that rates are asked for, have come, or will not.
    pub fn subscribe(&self) -> Receiver<()> {
        self.changes.subscribe()
    }

    /// The rates there are, and a number that changes with them.
    pub fn book(&self) -> (Arc<Book>, u64) {
        let state = lock(&self.state);
        (state.book.clone(), state.revision)
    }

    pub fn standing(&self) -> Standing {
        let state = lock(&self.state);
        match &state.error {
            _ if !state.kept.tables.is_empty() => Standing::Ready,
            Some(error) if state.fetching.is_empty() => Standing::Failed(error.clone()),
            _ => Standing::Fetching,
        }
    }

    /// Whether an answer is on its way that may have a rate which is missing now.
    pub fn is_fetching(&self) -> bool {
        !lock(&self.state).fetching.is_empty()
    }

    /// Reads the file the first time, and fetches what is missing or old on threads of their own: the rates
    /// of money, and with `coins` the prices of crypto currencies. Returns at once; `changed` is called each
    /// time that some have come, or will not.
    pub fn refresh(&self, coins: bool, changed: impl Fn() + Send + Sync + 'static) {
        let groups: &[Group] = match coins {
            true => &[Group::Money, Group::Coins],
            false => &[Group::Money],
        };
        self.fetch_due(groups, Wish::Conversion, changed);
    }

    /// The same because the user asked for it: everything that is older than a minute, or than an hour from a
    /// source that wants to be asked no more than that.
    pub fn fetch_now(&self, changed: impl Fn() + Send + Sync + 'static) -> FetchNow {
        self.fetch_due(&[Group::Money, Group::Coins], Wish::User, changed)
    }

    fn fetch_due(
        &self,
        groups: &[Group],
        wish: Wish,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> FetchNow {
        let changed = Arc::new(changed);
        let now = self.now();
        let mut state = lock(&self.state);
        if !state.is_open {
            state.read_file(&self.file);
        }
        let due: Vec<Group> = (groups.iter().copied())
            .filter(|group| {
                !state.fetching.contains(group) && state.next(*group, wish, now).is_some()
            })
            .collect();
        state.fetching.extend(&due);
        drop(state);
        if due.is_empty() {
            return FetchNow::NotNeeded;
        }
        self.changes.publish(());
        for group in due {
            let (this, changed) = (self.clone(), changed.clone());
            let spawned = spawn("exchange rates", move || {
                this.load(group, wish);
                changed();
                this.changes.publish(());
            });
            if let Err(error) = spawned {
                let mut state = lock(&self.state);
                state.fetching.retain(|fetching| *fetching != group);
                state.error = Some(error.to_string());
            }
        }
        FetchNow::Started
    }

    /// Asks the sources of a group one after the other until one has answered, or the user has forbidden it.
    fn load(&self, group: Group, wish: Wish) {
        // Each source once, whatever the clock does meanwhile.
        for _ in group.sources() {
            if !(self.may_download)() {
                break;
            }
            let Some(source) = lock(&self.state).next(group, wish, self.now()) else {
                break;
            };
            let answer = self.ask(source);
            let mut state = lock(&self.state);
            if state.take(source, answer, self.now())
                && let Err(error) = fs::save_json(&self.file, &state.kept)
            {
                log::warn!("the exchange rates are not kept: {error}");
            }
        }
        let mut state = lock(&self.state);
        state.fetching.retain(|fetching| *fetching != group);
    }

    fn ask(&self, source: Source) -> Result<Table, Unanswered> {
        let fetch = (self.fetch.as_ref()).ok_or_else(|| "there is no network".to_owned())?;
        let text = fetch.get(source.address()).map_err(|error| Unanswered {
            error: error.to_string(),
            is_refused: error == FetchError::Status(TOO_MANY_REQUESTS),
        })?;
        Ok(source.read(&text, self.now())?)
    }

    fn now(&self) -> u64 {
        u64::try_from(self.clock.unix_time()).unwrap_or(0)
    }

    /// Why there is no rate for a currency, though there are others.
    pub fn why_missing(&self, currency: &Currency) -> String {
        let group = match currency.is_crypto() {
            true => Group::Coins,
            false => Group::Money,
        };
        let state = lock(&self.state);
        let first = group.sources().first();
        match first.and_then(|source| state.failures.get(source)) {
            Some(failure) => format!(
                "The rates could not be updated. {}",
                sentence(&failure.error)
            ),
            None => "None of the sources publishes it now".to_owned(),
        }
    }

    /// How it stands with each source.
    pub fn report(&self) -> RatesReport {
        let mut state = lock(&self.state);
        if !state.is_open {
            state.read_file(&self.file);
        }
        let now = self.now();
        let report = |source: Source| {
            let table = state.kept.tables.get(&source);
            let newest =
                table.and_then(|table| table.per_dollar.values().map(|rate| rate.as_of).max());
            let fetched = table.and_then(|table| {
                let fetched = i64::try_from(table.fetched).ok()?;
                self.moment(AsOf::Time(fetched))
            });
            let is_fallback = matches!(source, Source::ExchangeRateApi | Source::Ecb);
            let state_text = match (newest.and_then(|as_of| self.moment(as_of)), fetched) {
                (Some(as_of), Some(fetched)) => {
                    let what = match source {
                        Source::CoinLore => "Prices",
                        _ => "Rates",
                    };
                    format!("{what} of {as_of}, fetched {fetched}")
                }
                _ if state.failures.contains_key(&source) => "Nothing from it yet".to_owned(),
                _ if is_fallback => "Not needed so far".to_owned(),
                _ => "Not fetched yet".to_owned(),
            };
            let problem = state.failures.get(&source).map(|failure| {
                let until = i64::try_from(failure.until).ok();
                let until = until.and_then(|until| self.moment(AsOf::Time(until)));
                match until {
                    Some(until) if failure.is_refused && now < failure.until => {
                        format!("It was asked too often. Not asked again before {until}.")
                    }
                    _ => format!("Not updated. {}", sentence(&failure.error)),
                }
            });
            SourceReport {
                name: source.name(),
                about: source.about(),
                credit: source.credit(),
                state: state_text,
                problem,
            }
        };
        RatesReport {
            is_fetching: !state.fetching.is_empty(),
            sources: Source::ALL.map(report).to_vec(),
        }
    }

    /// A day or a time for the user: "24 Dec", "15:49", "24 Dec, 15:49", with the year if it is not this one.
    /// `None` if the system does not know the local time.
    fn moment(&self, as_of: AsOf) -> Option<String> {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let today = self.today();
        let day_text = |day: Date| {
            let month = MONTHS[usize::from(day.month() - 1) % 12];
            match today {
                Some(today) if today.year() == day.year() => format!("{} {month}", day.day()),
                _ => format!("{} {month} {}", day.day(), day.year()),
            }
        };
        Some(match as_of {
            AsOf::Day(day) => day_text(day),
            AsOf::Time(seconds) => {
                let local = self.clock.local(seconds)?;
                let (hour, minute, _) = local.time();
                let time = format!("{hour:02}:{minute:02}");
                match Some(local.date) == today {
                    true => time,
                    false => format!("{}, {time}", day_text(local.date)),
                }
            }
        })
    }

    fn today(&self) -> Option<Date> {
        let now = self.clock.local(self.clock.unix_time());
        now.map(|now| now.date)
    }

    /// How old a rate is, for the user: "Rate of 24 Dec", "Price of 15:49". `has_coin` says whether it is one
    /// of a crypto currency. Empty if there is nothing to say.
    pub fn note(&self, quote: &Quote, has_coin: bool) -> String {
        let Some(as_of) = quote.as_of else {
            return String::new();
        };
        let Some(moment) = self.moment(as_of) else {
            return String::new();
        };
        let today = self.today();
        let mut note = match as_of {
            AsOf::Time(_) => format!("Price of {moment}"),
            AsOf::Day(_) if has_coin && !quote.sources.contains(&Source::CoinLore.id()) => {
                format!("Daily price of {moment}")
            }
            AsOf::Day(_) => format!("Rate of {moment}"),
        };
        let now = self.now();
        let state = lock(&self.state);
        let is_from = |source: &Source| quote.sources.contains(&source.id());
        let is_updating = state.fetching.iter().any(|group| {
            // The daily price of a coin gives way to a newer one.
            group.sources().iter().any(is_from) || (*group == Group::Coins && has_coin)
        });
        // Rates of money that were not fetched lately may not be the last ones.
        let money = Group::Money.sources();
        let mut of_money = money.iter().filter(|source| is_from(source));
        let is_current = of_money.all(|source| state.is_fresh(*source, MONEY_LASTS, now));
        let has_failed = state
            .failures
            .keys()
            .any(|source| is_from(source) || (!is_current && money.contains(source)));
        drop(state);
        let is_old = matches!((as_of, today), (AsOf::Day(day), Some(today))
            if today.to_days() - day.to_days() >= 2);
        if is_updating {
            note.push_str(", updating");
        } else if has_failed {
            note.push_str(", could not be updated");
        } else if is_old && is_current {
            note.push_str(", the last published");
        }
        note
    }
}

/// Reads "2026-12-24".
fn date(text: &str) -> Option<Date> {
    let mut parts = text.splitn(3, '-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    Date::new(year, month, parts.next()?.parse().ok()?)
}

/// Reads "2026-12-27T15:53:01Z", in seconds since 1970.
fn time(text: &str) -> Option<i64> {
    let (day, time) = text.strip_suffix('Z')?.split_once('T')?;
    let mut parts = time.splitn(3, ':');
    let hour = parts.next()?.parse().ok()?;
    let minute = parts.next()?.parse().ok()?;
    // Without a fraction.
    let second = parts.next()?.split('.').next()?.parse().ok()?;
    Some(deck_math::DateTime::new(date(day)?, hour, minute, second)?.to_seconds())
}

fn day_of(seconds: u64) -> Option<Date> {
    let seconds = i64::try_from(seconds).ok()?;
    Some(deck_math::DateTime::from_seconds(seconds)?.date)
}

fn is_rate(rate: f64) -> bool {
    rate.is_finite() && rate > 0.0
}

/// The currency with exactly this code, which is of this sort.
fn known(code: &str, is_crypto: bool) -> Option<&'static Currency> {
    let mut all = Currency::all().iter();
    all.find(|currency| currency.code() == code && currency.is_crypto() == is_crypto)
}

/// The table for the rates of one unit of `base`, each with its day. `None` if the dollar is not among them.
fn from_base(
    base: &str,
    rates: impl Iterator<Item = (String, f64, Date)>,
    fetched: u64,
) -> Option<Table> {
    // The feeds are ahead of the calendar on weekends.
    let today = day_of(fetched)?;
    let rates: BTreeMap<String, (f64, Date)> = rates
        .filter(|(code, rate, _)| {
            is_rate(*rate) && (known(code, false).is_some() || known(code, true).is_some())
        })
        .map(|(code, rate, day)| (code, (rate, day.min(today))))
        .collect();
    let (dollar, dollar_day) = rates.get(DOLLAR).copied()?;
    let mut per_dollar: BTreeMap<String, Rate> = rates
        .into_iter()
        .filter(|(code, _)| code != DOLLAR)
        .map(|(code, (rate, day))| {
            let as_of = AsOf::Day(day.min(dollar_day));
            let rate = rate / dollar;
            (code, Rate { rate, as_of })
        })
        .collect();
    let base_rate = Rate {
        rate: 1.0 / dollar,
        as_of: AsOf::Day(dollar_day),
    };
    per_dollar.insert(base.to_owned(), base_rate);
    Some(Table {
        fetched,
        per_dollar,
    })
}

/// `[{"date":"2026-12-27","base":"EUR","quote":"UAH","rate":50.0}, ...]`
fn read_frankfurter(text: &str, fetched: u64) -> Option<Table> {
    #[derive(Deserialize)]
    struct Row {
        date: String,
        base: String,
        quote: String,
        rate: f64,
    }
    let rows: Vec<Value> = serde_json::from_str(text).ok()?;
    // One that cannot be read does not spoil the others.
    let rows = rows
        .into_iter()
        .filter_map(|row| serde_json::from_value::<Row>(row).ok());
    let rows: Vec<Row> = rows.collect();
    let base = rows.first()?.base.clone();
    let rates = rows
        .into_iter()
        .filter(|row| row.base == base)
        .filter_map(|row| Some((row.quote, row.rate, date(&row.date)?)));
    from_base(&base, rates, fetched)
}

/// `{"result":"success","base_code":"USD","time_last_update_unix":...,"rates":{"UAH":40.0, ...}}`
fn read_exchange_rate_api(text: &str, fetched: u64) -> Result<Option<Table>, String> {
    #[derive(Deserialize)]
    struct Answer {
        result: String,
        #[serde(default, rename = "error-type")]
        error: String,
        #[serde(default)]
        base_code: String,
        #[serde(default)]
        time_last_update_unix: u64,
        /// When the service ends, or 0.
        #[serde(default)]
        time_eol_unix: u64,
        #[serde(default)]
        rates: BTreeMap<String, f64>,
    }
    let Ok(answer) = serde_json::from_str::<Answer>(text) else {
        return Ok(None);
    };
    if answer.result != "success" {
        return Err(format!("the server says {:?}", answer.error));
    }
    if answer.time_eol_unix != 0 {
        log::warn!("ExchangeRate-API announces the end of the service that is used here");
    }
    let Some(day) = day_of(answer.time_last_update_unix) else {
        return Ok(None);
    };
    if answer.base_code != DOLLAR || answer.time_last_update_unix == 0 {
        return Ok(None);
    }
    let rates = answer.rates.into_iter();
    let mut table = from_base(DOLLAR, rates.map(|(code, rate)| (code, rate, day)), fetched);
    if let Some(table) = &mut table {
        table.per_dollar.remove(DOLLAR);
    }
    Ok(table)
}

/// `{"data":[{"symbol":"BTC","price_usd":"50000", ...}, ...],"meta":{"synced_at":"2026-12-27T15:53:01Z"}}`
fn read_coin_lore(text: &str, fetched: u64) -> Option<Table> {
    #[derive(Deserialize)]
    struct Answer {
        data: Vec<Value>,
        meta: Meta,
    }
    #[derive(Deserialize)]
    struct Meta {
        synced_at: String,
    }
    #[derive(Deserialize)]
    struct Coin {
        symbol: String,
        price_usd: String,
    }
    let answer: Answer = serde_json::from_str(text).ok()?;
    let synced = time(&answer.meta.synced_at)?.min(i64::try_from(fetched).ok()?);
    let mut per_dollar = BTreeMap::new();
    for coin in answer.data {
        let Ok(coin) = serde_json::from_value::<Coin>(coin) else {
            continue;
        };
        let price = coin.price_usd.parse::<f64>().unwrap_or(0.0);
        // Some have the code of a currency that is money, or of a larger coin, which comes first.
        if let Some(currency) = known(&coin.symbol.to_uppercase(), true)
            && is_rate(price)
            && is_rate(1.0 / price)
        {
            let as_of = AsOf::Time(synced);
            let rate = 1.0 / price;
            let entry = per_dollar.entry(currency.code().to_owned());
            entry.or_insert(Rate { rate, as_of });
        }
    }
    Some(Table {
        fetched,
        per_dollar,
    })
}

/// The value of an attribute in a tag, in either kind of quotes.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = tag.split_once(&format!(" {name}="))?;
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest[1..].split_once(quote).map(|(value, _)| value)
}

/// Reads the bank's file, which is a list of `<Cube currency='USD' rate='1.0695'/>` in a
/// `<Cube time='2026-12-24'>`.
fn read_ecb(text: &str, fetched: u64) -> Option<Table> {
    let cubes = || text.split('<').filter(|tag| tag.starts_with("Cube"));
    let day = date(cubes().find_map(|tag| attribute(tag, "time"))?)?;
    let rates = cubes().filter_map(|tag| {
        let rate = attribute(tag, "rate")?.parse().ok()?;
        Some((attribute(tag, "currency")?.to_owned(), rate, day))
    });
    from_base("EUR", rates, fetched)
}

#[cfg(any(test, feature = "test-support"))]
pub(super) mod fake;
#[cfg(test)]
mod tests;
