//! Currencies and the hook that supplies their exchange rates.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::date::{Date, DateTime};

/// Supplies exchange rates. This crate never touches the network; the app fetches and caches rates and hands
/// them over through this trait.
pub trait RateProvider: Send + Sync {
    /// How many units of `to` one unit of `from` buys, both ISO 4217 codes in upper case or the
    /// [codes](Currency::code) of crypto currencies, or `None` if the pair is not known.
    ///
    /// Called during evaluation, so it must answer from memory and not block.
    fn rate(&self, from: &str, to: &str) -> Option<f64>;

    /// [`rate`](Self::rate) with what is known about it. A provider that knows the age of its rates says so
    /// here.
    fn quote(&self, from: &str, to: &str) -> Option<Quote> {
        let rate = self.rate(from, to)?;
        Some(Quote {
            rate,
            as_of: None,
            sources: Vec::new(),
        })
    }
}

/// When a rate was right. The order is by age, the oldest first; a day without a time counts as its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsOf {
    /// A rate that is set once a day, on this day.
    Day(Date),
    /// A price at a moment, in seconds since 1970.
    Time(i64),
}

impl AsOf {
    fn seconds(self) -> i64 {
        match self {
            Self::Day(date) => DateTime::midnight(date).to_seconds(),
            Self::Time(seconds) => seconds,
        }
    }
}

impl PartialOrd for AsOf {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AsOf {
    fn cmp(&self, other: &Self) -> Ordering {
        let is_time = |as_of: &Self| matches!(as_of, Self::Time(_));
        (self.seconds(), is_time(self)).cmp(&(other.seconds(), is_time(other)))
    }
}

/// A rate and where it comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    /// How many units of the one currency a unit of the other buys.
    pub rate: f64,
    /// When it was right. If two rates were crossed, the time of the older one; `None` if nobody knows.
    pub as_of: Option<AsOf>,
    /// The ids of the sources that the rate is from, as the provider names them.
    pub sources: Vec<&'static str>,
}

/// A [`RateProvider`] over a table of rates against one base currency, the shape rate feeds have.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RateTable {
    rates: BTreeMap<String, f64>,
}

impl RateTable {
    /// A table in which one unit of `base` buys the given amounts. Rates that are not positive and finite
    /// are dropped.
    #[must_use]
    pub fn new<S: Into<String>>(base: &str, rates: impl IntoIterator<Item = (S, f64)>) -> Self {
        let mut rates: BTreeMap<String, f64> = rates
            .into_iter()
            .map(|(code, rate)| (code.into().to_uppercase(), rate))
            .filter(|(_, rate)| rate.is_finite() && *rate > 0.0)
            .collect();
        rates.insert(base.to_uppercase(), 1.0);
        Self { rates }
    }
}

impl RateProvider for RateTable {
    fn rate(&self, from: &str, to: &str) -> Option<f64> {
        Some(self.rates.get(to)? / self.rates.get(from)?)
    }
}

/// A currency, or a crypto currency, that this crate knows. There is one of each, so they are passed around as
/// `&'static Currency` and compared by code.
pub struct Currency {
    code: &'static str,
    title: &'static str,
    /// Signs such as `$`, usable before and after the amount.
    signs: &'static [&'static str],
    /// Lower-case names besides the title; a plural `s` is understood.
    names: &'static [&'static str],
    /// Digits after the point that make sense for an amount.
    digits: usize,
    kind: CurrencyKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CurrencyKind {
    Fiat,
    /// A coin that is meant to be worth one unit of ordinary money, and is written like it.
    Stable,
    Coin,
}

impl Currency {
    /// The ISO 4217 code, or the usual one of a crypto currency, in capitals.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// The English name, such as "Canadian Dollar".
    #[must_use]
    pub fn title(&self) -> &'static str {
        self.title
    }

    /// The sign, such as `€`, where the currency has one of its own.
    #[must_use]
    pub fn sign(&self) -> Option<&'static str> {
        self.signs.first().copied()
    }

    /// Whether it is a crypto currency, stable coins included.
    #[must_use]
    pub fn is_crypto(&self) -> bool {
        self.kind != CurrencyKind::Fiat
    }

    /// How many digits after the point an amount has at most: 2 for dollars, 0 for yen, 8 for bitcoins.
    #[must_use]
    pub fn digits(&self) -> usize {
        self.digits
    }

    /// Whether amounts have all of [`digits`](Self::digits), as in `5.00 USD`; `0.5 BTC` has no zeros added.
    pub(crate) fn is_padded(&self) -> bool {
        self.kind != CurrencyKind::Coin
    }

    /// What the calculator rounds to, or `None` for significant digits.
    pub(crate) fn decimals(&self) -> Option<usize> {
        self.is_padded().then_some(self.digits)
    }

    pub(crate) fn signs(&self) -> &'static [&'static str] {
        self.signs
    }

    /// Everything it is called, in lower case.
    pub(crate) fn names(&self) -> impl Iterator<Item = std::borrow::Cow<'static, str>> {
        let title = std::iter::once(self.title.to_lowercase().into());
        title.chain(self.names.iter().map(|name| (*name).into()))
    }

    /// Finds a currency by its code, its sign or its full name, in any case: "uah", "€", "Canadian dollars".
    /// This is for what a user entered in full, such as a setting; what is still being typed is for
    /// [`complete_currency`](crate::complete_currency).
    #[must_use]
    pub fn find(text: &str) -> Option<&'static Self> {
        lookup(text.trim())
    }

    /// All of them: ordinary money first, then crypto currencies.
    #[must_use]
    pub fn all() -> &'static [Self] {
        CURRENCIES
    }
}

impl PartialEq for Currency {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
    }
}

impl Eq for Currency {}

impl std::fmt::Debug for Currency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code)
    }
}

type Texts = &'static [&'static str];

const fn row(
    kind: CurrencyKind,
    digits: usize,
    code: &'static str,
    title: &'static str,
    signs: Texts,
    names: Texts,
) -> Currency {
    Currency {
        code,
        title,
        signs,
        names,
        digits,
        kind,
    }
}

const fn money(code: &'static str, title: &'static str, signs: Texts, names: Texts) -> Currency {
    row(CurrencyKind::Fiat, 2, code, title, signs, names)
}

/// Without a smaller coin in use.
const fn whole(code: &'static str, title: &'static str, signs: Texts, names: Texts) -> Currency {
    row(CurrencyKind::Fiat, 0, code, title, signs, names)
}

/// Divided by a thousand.
const fn milli(code: &'static str, title: &'static str, names: Texts) -> Currency {
    row(CurrencyKind::Fiat, 3, code, title, &[], names)
}

const fn stable(code: &'static str, title: &'static str, names: Texts) -> Currency {
    row(CurrencyKind::Stable, 2, code, title, &[], names)
}

/// The digits follow the price: the last one is worth about a cent, or less.
const fn coin(
    digits: usize,
    code: &'static str,
    title: &'static str,
    signs: Texts,
    names: Texts,
) -> Currency {
    row(CurrencyKind::Coin, digits, code, title, signs, names)
}

/// Every currency of ISO 4217 that is in use and that the sources of the application publish, the Bulgarian
/// lev, which the euro replaced in 2026, and the crypto currencies that are traded most.
///
/// Among equals, completion follows this order. Units and words win over codes that look like them: the
/// calculator reads `cup` as the volume, see [`lookup`].
#[rustfmt::skip]
static CURRENCIES: &[Currency] = &[
    money("USD", "US Dollar", &["$", "US$"], &["dollar", "united states dollar", "american dollar", "buck"]),
    money("EUR", "Euro", &["€"], &[]),
    money("GBP", "British Pound", &["£"], &["pound sterling", "quid"]),
    whole("JPY", "Japanese Yen", &["¥"], &["yen"]),
    money("CNY", "Chinese Yuan", &["元"], &["yuan", "renminbi", "rmb"]),
    money("CHF", "Swiss Franc", &[], &["franc"]),
    money("CAD", "Canadian Dollar", &[], &[]),
    money("AUD", "Australian Dollar", &[], &[]),
    money("NZD", "New Zealand Dollar", &[], &[]),
    money("UAH", "Ukrainian Hryvnia", &["₴"], &["hryvnia"]),
    money("PLN", "Polish Zloty", &["zł"], &["zloty", "złoty"]),
    money("CZK", "Czech Koruna", &["Kč"], &["koruna"]),
    money("HUF", "Hungarian Forint", &[], &["forint"]),
    money("RON", "Romanian Leu", &[], &[]),
    money("BGN", "Bulgarian Lev", &[], &["lev"]),
    money("SEK", "Swedish Krona", &[], &["swedish kronor"]),
    money("NOK", "Norwegian Krone", &[], &["norwegian kroner"]),
    money("DKK", "Danish Krone", &[], &["danish kroner"]),
    whole("ISK", "Icelandic Krona", &[], &[]),
    money("RSD", "Serbian Dinar", &[], &[]),
    money("MDL", "Moldovan Leu", &[], &[]),
    money("GEL", "Georgian Lari", &["₾"], &["lari"]),
    money("AMD", "Armenian Dram", &["֏"], &["dram"]),
    money("KZT", "Kazakhstani Tenge", &["₸"], &["tenge"]),
    money("RUB", "Russian Ruble", &["₽"], &["ruble", "rouble", "russian rouble"]),
    money("BYN", "Belarusian Ruble", &[], &["belarusian rouble"]),
    money("TRY", "Turkish Lira", &["₺"], &["lira"]),
    money("ILS", "Israeli Shekel", &["₪"], &["shekel", "new shekel"]),
    money("AED", "UAE Dirham", &[], &["dirham", "united arab emirates dirham"]),
    money("SAR", "Saudi Riyal", &[], &[]),
    money("QAR", "Qatari Riyal", &[], &[]),
    money("EGP", "Egyptian Pound", &[], &[]),
    money("ZAR", "South African Rand", &[], &["rand"]),
    money("NGN", "Nigerian Naira", &["₦"], &["naira"]),
    money("KES", "Kenyan Shilling", &[], &[]),
    money("MAD", "Moroccan Dirham", &[], &[]),
    money("INR", "Indian Rupee", &["₹"], &["rupee"]),
    money("PKR", "Pakistani Rupee", &[], &[]),
    money("BDT", "Bangladeshi Taka", &["৳"], &["taka"]),
    money("LKR", "Sri Lankan Rupee", &[], &[]),
    money("NPR", "Nepalese Rupee", &[], &[]),
    money("MUR", "Mauritian Rupee", &[], &[]),
    money("SCR", "Seychellois Rupee", &[], &[]),
    whole("KRW", "South Korean Won", &["₩"], &["won", "korean won"]),
    whole("VND", "Vietnamese Dong", &["₫"], &["dong"]),
    money("THB", "Thai Baht", &["฿"], &["baht"]),
    money("IDR", "Indonesian Rupiah", &[], &["rupiah"]),
    money("MYR", "Malaysian Ringgit", &[], &["ringgit"]),
    money("SGD", "Singapore Dollar", &[], &[]),
    money("HKD", "Hong Kong Dollar", &[], &[]),
    money("TWD", "New Taiwan Dollar", &[], &["taiwan dollar"]),
    money("PHP", "Philippine Peso", &["₱"], &[]),
    money("MXN", "Mexican Peso", &[], &[]),
    money("BRL", "Brazilian Real", &["R$"], &["reais"]),
    money("ARS", "Argentine Peso", &[], &[]),
    whole("CLP", "Chilean Peso", &[], &[]),
    money("COP", "Colombian Peso", &[], &[]),
    money("PEN", "Peruvian Sol", &[], &[]),
    money("AFN", "Afghan Afghani", &["؋"], &["afghani"]),
    money("ALL", "Albanian Lek", &[], &["lek"]),
    money("AOA", "Angolan Kwanza", &[], &["kwanza"]),
    money("AWG", "Aruban Florin", &[], &["florin"]),
    money("AZN", "Azerbaijani Manat", &["₼"], &[]),
    money("BAM", "Bosnian Convertible Mark", &[], &["convertible mark", "bosnian mark"]),
    money("BBD", "Barbadian Dollar", &[], &["barbados dollar"]),
    milli("BHD", "Bahraini Dinar", &[]),
    whole("BIF", "Burundian Franc", &[], &[]),
    money("BMD", "Bermudian Dollar", &[], &["bermuda dollar"]),
    money("BND", "Brunei Dollar", &[], &[]),
    money("BOB", "Bolivian Boliviano", &[], &["boliviano"]),
    money("BSD", "Bahamian Dollar", &[], &[]),
    money("BTN", "Bhutanese Ngultrum", &[], &["ngultrum"]),
    money("BWP", "Botswana Pula", &[], &["pula"]),
    money("BZD", "Belize Dollar", &[], &[]),
    money("CDF", "Congolese Franc", &[], &[]),
    money("CRC", "Costa Rican Colon", &["₡"], &["costa rican colón"]),
    money("CUP", "Cuban Peso", &[], &[]),
    money("CVE", "Cape Verdean Escudo", &[], &["escudo"]),
    whole("DJF", "Djiboutian Franc", &[], &[]),
    money("DOP", "Dominican Peso", &[], &[]),
    money("DZD", "Algerian Dinar", &[], &[]),
    money("ERN", "Eritrean Nakfa", &[], &["nakfa"]),
    money("ETB", "Ethiopian Birr", &[], &["birr"]),
    money("FJD", "Fijian Dollar", &[], &["fiji dollar"]),
    money("FKP", "Falkland Islands Pound", &[], &["falkland pound"]),
    money("GHS", "Ghanaian Cedi", &["₵"], &["cedi"]),
    money("GIP", "Gibraltar Pound", &[], &[]),
    money("GMD", "Gambian Dalasi", &[], &["dalasi"]),
    whole("GNF", "Guinean Franc", &[], &[]),
    money("GTQ", "Guatemalan Quetzal", &[], &["quetzal"]),
    money("GYD", "Guyanese Dollar", &[], &["guyana dollar"]),
    money("HNL", "Honduran Lempira", &[], &["lempira"]),
    money("HTG", "Haitian Gourde", &[], &["gourde"]),
    whole("IQD", "Iraqi Dinar", &[], &[]),
    money("IRR", "Iranian Rial", &[], &[]),
    money("JMD", "Jamaican Dollar", &[], &[]),
    milli("JOD", "Jordanian Dinar", &[]),
    money("KGS", "Kyrgyzstani Som", &[], &["kyrgyz som"]),
    money("KHR", "Cambodian Riel", &["៛"], &["riel"]),
    whole("KMF", "Comorian Franc", &[], &[]),
    money("KPW", "North Korean Won", &[], &[]),
    milli("KWD", "Kuwaiti Dinar", &[]),
    money("KYD", "Cayman Islands Dollar", &[], &["cayman dollar"]),
    money("LAK", "Lao Kip", &["₭"], &["kip"]),
    money("LBP", "Lebanese Pound", &[], &["lebanese lira"]),
    money("LRD", "Liberian Dollar", &[], &[]),
    money("LSL", "Lesotho Loti", &[], &["loti"]),
    milli("LYD", "Libyan Dinar", &[]),
    money("MGA", "Malagasy Ariary", &[], &["ariary"]),
    money("MKD", "Macedonian Denar", &[], &["denar"]),
    money("MMK", "Myanmar Kyat", &[], &["kyat", "burmese kyat"]),
    money("MNT", "Mongolian Tugrik", &["₮"], &["tugrik", "tögrög"]),
    money("MOP", "Macanese Pataca", &[], &["pataca"]),
    money("MRU", "Mauritanian Ouguiya", &[], &["ouguiya"]),
    money("MVR", "Maldivian Rufiyaa", &[], &["rufiyaa"]),
    money("MWK", "Malawian Kwacha", &[], &[]),
    money("MZN", "Mozambican Metical", &[], &["metical"]),
    money("NAD", "Namibian Dollar", &[], &["namibia dollar"]),
    money("NIO", "Nicaraguan Cordoba", &[], &["cordoba", "córdoba"]),
    milli("OMR", "Omani Rial", &[]),
    money("PAB", "Panamanian Balboa", &[], &["balboa"]),
    money("PGK", "Papua New Guinean Kina", &[], &["kina"]),
    whole("PYG", "Paraguayan Guarani", &["₲"], &["guarani", "guaraní"]),
    whole("RWF", "Rwandan Franc", &[], &[]),
    money("SBD", "Solomon Islands Dollar", &[], &[]),
    money("SDG", "Sudanese Pound", &[], &[]),
    money("SHP", "Saint Helena Pound", &[], &[]),
    money("SLE", "Sierra Leonean Leone", &[], &["leone"]),
    money("SOS", "Somali Shilling", &[], &[]),
    money("SRD", "Surinamese Dollar", &[], &["suriname dollar"]),
    money("SSP", "South Sudanese Pound", &[], &[]),
    money("STN", "Sao Tome and Principe Dobra", &[], &["dobra"]),
    money("SVC", "Salvadoran Colon", &[], &["salvadoran colón"]),
    money("SYP", "Syrian Pound", &[], &["syrian lira"]),
    money("SZL", "Swazi Lilangeni", &[], &["lilangeni"]),
    money("TJS", "Tajikistani Somoni", &[], &["somoni"]),
    money("TMT", "Turkmenistani Manat", &[], &["turkmen manat"]),
    milli("TND", "Tunisian Dinar", &[]),
    money("TOP", "Tongan Paanga", &[], &["paanga", "pa'anga"]),
    money("TTD", "Trinidad and Tobago Dollar", &[], &["trinidad dollar"]),
    money("TZS", "Tanzanian Shilling", &[], &[]),
    whole("UGX", "Ugandan Shilling", &[], &[]),
    money("UYU", "Uruguayan Peso", &[], &[]),
    money("UZS", "Uzbekistani Som", &[], &["uzbek som"]),
    money("VES", "Venezuelan Bolivar", &[], &["bolivar", "bolívar"]),
    whole("VUV", "Vanuatu Vatu", &[], &["vatu"]),
    money("WST", "Samoan Tala", &[], &["tala"]),
    whole("XAF", "Central African CFA Franc", &[], &[]),
    money("XCD", "East Caribbean Dollar", &[], &[]),
    money("XCG", "Caribbean Guilder", &[], &["guilder"]),
    money("XDR", "Special Drawing Rights", &[], &["special drawing right"]),
    whole("XOF", "West African CFA Franc", &[], &["cfa franc"]),
    whole("XPF", "CFP Franc", &[], &["pacific franc"]),
    money("YER", "Yemeni Rial", &[], &[]),
    money("ZMW", "Zambian Kwacha", &[], &[]),
    money("ZWG", "Zimbabwe Gold", &[], &[]),
    coin(8, "BTC", "Bitcoin", &["₿"], &[]),
    coin(6, "ETH", "Ether", &["Ξ"], &["ethereum"]),
    stable("USDT", "Tether", &["tether usd"]),
    stable("USDC", "USD Coin", &[]),
    coin(5, "BNB", "BNB", &[], &["binance coin"]),
    coin(2, "XRP", "XRP", &[], &["ripple"]),
    coin(4, "SOL", "Solana", &[], &[]),
    coin(2, "TRX", "TRON", &[], &[]),
    coin(2, "DOGE", "Dogecoin", &[], &[]),
    coin(2, "ADA", "Cardano", &["₳"], &[]),
    coin(4, "XMR", "Monero", &[], &[]),
    coin(4, "LTC", "Litecoin", &["Ł"], &[]),
    coin(5, "BCH", "Bitcoin Cash", &[], &[]),
    coin(3, "LINK", "Chainlink", &[], &[]),
    coin(2, "XLM", "Stellar", &[], &["stellar lumen"]),
    coin(3, "AVAX", "Avalanche", &[], &[]),
    coin(5, "ZEC", "Zcash", &[], &[]),
    stable("DAI", "Dai", &[]),
    coin(2, "DOT", "Polkadot", &[], &[]),
    coin(2, "SUI", "Sui", &[], &[]),
    coin(2, "HBAR", "Hedera", &[], &[]),
    coin(4, "HYPE", "Hyperliquid", &[], &[]),
    coin(0, "SHIB", "Shiba Inu", &[], &[]),
    coin(3, "UNI", "Uniswap", &[], &[]),
    coin(2, "NEAR", "NEAR Protocol", &[], &[]),
    coin(4, "TAO", "Bittensor", &[], &[]),
    coin(4, "AAVE", "Aave", &[], &[]),
    coin(0, "PEPE", "Pepe", &[], &[]),
    coin(2, "ICP", "Internet Computer", &[], &[]),
    coin(3, "ETC", "Ethereum Classic", &[], &[]),
    coin(2, "KAS", "Kaspa", &[], &[]),
    coin(2, "ATOM", "Cosmos", &[], &[]),
    coin(2, "ALGO", "Algorand", &[], &[]),
    coin(2, "APT", "Aptos", &[], &[]),
    coin(2, "ARB", "Arbitrum", &[], &[]),
    coin(2, "POL", "Polygon", &[], &[]),
    coin(2, "FIL", "Filecoin", &[], &[]),
    coin(2, "XTZ", "Tezos", &[], &[]),
    coin(2, "VET", "VeChain", &[], &[]),
    coin(2, "RENDER", "Render", &[], &[]),
    coin(2, "CRO", "Cronos", &[], &[]),
    coin(4, "DASH", "Dash", &[], &[]),
    coin(2, "INJ", "Injective", &[], &[]),
    coin(2, "STX", "Stacks", &[], &[]),
    coin(2, "TIA", "Celestia", &[], &[]),
    coin(2, "SEI", "Sei", &[], &[]),
    coin(2, "ONDO", "Ondo", &[], &[]),
    coin(2, "ENA", "Ethena", &[], &[]),
    coin(2, "CRV", "Curve DAO", &[], &[]),
    coin(2, "LDO", "Lido DAO", &[], &[]),
    coin(2, "FET", "Fetch.ai", &[], &[]),
    coin(2, "WLD", "Worldcoin", &[], &[]),
    coin(4, "QNT", "Quant", &[], &[]),
    coin(2, "AXS", "Axie Infinity", &[], &[]),
    coin(2, "CHZ", "Chiliz", &[], &[]),
    coin(2, "MANA", "Decentraland", &[], &[]),
    coin(2, "SNX", "Synthetix", &[], &[]),
    coin(6, "WBTC", "Wrapped Bitcoin", &[], &[]),
    coin(5, "PAXG", "PAX Gold", &[], &[]),
    coin(5, "XAUT", "Tether Gold", &[], &[]),
    stable("USDE", "Ethena USDe", &[]),
    stable("PYUSD", "PayPal USD", &[]),
    stable("FDUSD", "First Digital USD", &[]),
    stable("TUSD", "TrueUSD", &[]),
    stable("RLUSD", "Ripple USD", &[]),
    stable("EURC", "Euro Coin", &[]),
];

/// Codes that are everyday words. The calculator and completion take them for money only in capitals:
/// `10 all` and `top 10` are not about Albania and Tonga.
const WORDS: &[&str] = &["ALL", "CUP", "TOP"];

/// Whether this spelling of a code is only the word that it looks like.
pub(crate) fn is_only_a_word(name: &str) -> bool {
    WORDS
        .iter()
        .any(|word| word.eq_ignore_ascii_case(name) && *word != name)
}

/// Finds a currency by code (any case), sign or name.
pub(crate) fn lookup(name: &str) -> Option<&'static Currency> {
    let lower = name.to_lowercase();
    let singular = lower.strip_suffix('s').unwrap_or(&lower);
    let by_code = || {
        let mut all = CURRENCIES.iter();
        all.find(|c| c.code.eq_ignore_ascii_case(name) && !is_only_a_word(name))
    };
    by_code().or_else(|| {
        let mut all = CURRENCIES.iter();
        all.find(|c| {
            // The titles are ASCII.
            let is_title = |text| c.title.eq_ignore_ascii_case(text);
            c.signs.contains(&name)
                || c.names
                    .iter()
                    .any(|known| *known == lower || *known == singular)
                || is_title(name)
                || is_title(singular)
        })
    })
}

/// Whether a character is a currency sign that forms a name on its own.
pub(crate) fn is_sign(c: char) -> bool {
    matches!(c, '$' | '€' | '£' | '¥') || ('\u{20A0}'..='\u{20CF}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_crosses_through_its_base() {
        let table = RateTable::new("eur", [("USD", 1.25), ("GBP", 0.5), ("BAD", f64::NAN)]);
        assert_eq!(table.rate("USD", "GBP"), Some(0.4));
        assert_eq!(table.rate("EUR", "USD"), Some(1.25));
        assert_eq!(table.rate("EUR", "BAD"), None);
    }

    #[test]
    fn the_older_rate_counts() {
        let day = |day| AsOf::Day(Date::new(2026, 12, day).unwrap());
        let noon =
            AsOf::Time(DateTime::midnight(Date::new(2026, 12, 27).unwrap()).to_seconds() + 43_200);
        assert!(day(26) < day(27) && day(27) < noon && noon < day(28));
        let table = RateTable::new("EUR", [("USD", 1.25)]);
        assert_eq!(table.quote("EUR", "USD").unwrap().as_of, None);
        assert_eq!(table.quote("EUR", "UAH"), None);
    }

    #[test]
    fn names_are_unique() {
        for c in CURRENCIES {
            for name in c.signs.iter().chain(c.names).chain([&c.code, &c.title]) {
                assert_eq!(lookup(name).unwrap().code, c.code, "{name}");
            }
        }
        assert_eq!(lookup("euros").unwrap().code, "EUR");
        assert_eq!(Currency::find(" Canadian Dollars ").unwrap().code, "CAD");
        assert_eq!(Currency::find("usdt").unwrap().code, "USDT");
        assert_eq!(Currency::find("dol"), None);
    }

    #[test]
    fn words_are_money_only_in_capitals() {
        assert_eq!(lookup("ALL").unwrap().title, "Albanian Lek");
        assert_eq!(lookup("all"), None);
        assert_eq!(lookup("Top"), None);
        assert_eq!(lookup("tongan paanga").unwrap().code, "TOP");
    }
}
