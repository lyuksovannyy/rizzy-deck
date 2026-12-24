//! Currencies and the hook that supplies their exchange rates.

use std::collections::BTreeMap;

/// Supplies exchange rates. This crate never touches the network; the app fetches and caches rates and hands
/// them over through this trait.
pub trait RateProvider: Send + Sync {
    /// How many units of `to` one unit of `from` buys, both ISO 4217 codes in upper case (plus `BTC` and
    /// `ETH`), or `None` if the pair is not known.
    ///
    /// Called during evaluation, so it must answer from memory and not block.
    fn rate(&self, from: &str, to: &str) -> Option<f64>;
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

/// A currency the calculator recognises.
#[derive(Debug)]
pub(crate) struct Currency {
    pub code: &'static str,
    /// Signs such as `$`, usable before and after the amount.
    pub signs: &'static [&'static str],
    /// Lower-case names; a plural `s` is understood.
    pub names: &'static [&'static str],
    /// Digits after the point, or `None` to show significant digits instead.
    pub decimals: Option<usize>,
}

const fn currency(
    code: &'static str,
    signs: &'static [&'static str],
    names: &'static [&'static str],
) -> Currency {
    Currency {
        code,
        signs,
        names,
        decimals: Some(2),
    }
}

const fn whole(
    code: &'static str,
    signs: &'static [&'static str],
    names: &'static [&'static str],
) -> Currency {
    Currency {
        code,
        signs,
        names,
        decimals: Some(0),
    }
}

const fn crypto(
    code: &'static str,
    signs: &'static [&'static str],
    names: &'static [&'static str],
) -> Currency {
    Currency {
        code,
        signs,
        names,
        decimals: None,
    }
}

/// Codes that collide with units or words (`CUP`, `ALL`, `TOP`) are left out on purpose.
static CURRENCIES: &[Currency] = &[
    currency("USD", &["$", "US$"], &["dollar", "us dollar", "buck"]),
    currency("EUR", &["€"], &["euro"]),
    currency("GBP", &["£"], &["pound sterling", "british pound", "quid"]),
    whole("JPY", &["¥"], &["yen"]),
    currency("CNY", &["元"], &["yuan", "renminbi", "rmb"]),
    currency("CHF", &[], &["swiss franc", "franc"]),
    currency("CAD", &[], &["canadian dollar"]),
    currency("AUD", &[], &["australian dollar"]),
    currency("NZD", &[], &["new zealand dollar"]),
    currency("UAH", &["₴"], &["hryvnia", "hryvnias"]),
    currency("PLN", &["zł"], &["zloty", "złoty"]),
    currency("CZK", &["Kč"], &["czech koruna", "koruna"]),
    currency("HUF", &[], &["forint"]),
    currency("RON", &[], &["romanian leu"]),
    currency("BGN", &[], &["lev"]),
    currency("SEK", &[], &["swedish krona", "swedish kronor"]),
    currency("NOK", &[], &["norwegian krone", "norwegian kroner"]),
    currency("DKK", &[], &["danish krone", "danish kroner"]),
    whole("ISK", &[], &["icelandic krona"]),
    currency("RSD", &[], &["serbian dinar"]),
    currency("MDL", &[], &["moldovan leu"]),
    currency("GEL", &["₾"], &["lari"]),
    currency("AMD", &["֏"], &["dram"]),
    currency("KZT", &["₸"], &["tenge"]),
    currency("RUB", &["₽"], &["ruble", "rouble"]),
    currency("BYN", &[], &["belarusian ruble"]),
    currency("TRY", &["₺"], &["turkish lira", "lira"]),
    currency("ILS", &["₪"], &["shekel"]),
    currency("AED", &[], &["dirham"]),
    currency("SAR", &[], &["saudi riyal"]),
    currency("QAR", &[], &["qatari riyal"]),
    currency("EGP", &[], &["egyptian pound"]),
    currency("ZAR", &[], &["rand"]),
    currency("NGN", &["₦"], &["naira"]),
    currency("KES", &[], &["kenyan shilling"]),
    currency("MAD", &[], &["moroccan dirham"]),
    currency("INR", &["₹"], &["rupee", "indian rupee"]),
    currency("PKR", &[], &["pakistani rupee"]),
    currency("BDT", &["৳"], &["taka"]),
    currency("LKR", &[], &["sri lankan rupee"]),
    whole("KRW", &["₩"], &["korean won"]),
    whole("VND", &["₫"], &["vietnamese dong"]),
    currency("THB", &["฿"], &["baht"]),
    currency("IDR", &[], &["rupiah"]),
    currency("MYR", &[], &["ringgit"]),
    currency("SGD", &[], &["singapore dollar"]),
    currency("HKD", &[], &["hong kong dollar"]),
    currency("TWD", &[], &["taiwan dollar"]),
    currency("PHP", &["₱"], &["philippine peso"]),
    currency("MXN", &[], &["mexican peso"]),
    currency("BRL", &["R$"], &["brazilian real"]),
    currency("ARS", &[], &["argentine peso"]),
    whole("CLP", &[], &["chilean peso"]),
    currency("COP", &[], &["colombian peso"]),
    currency("PEN", &[], &["peruvian sol"]),
    crypto("BTC", &["₿"], &["bitcoin"]),
    crypto("ETH", &["Ξ"], &["ether", "ethereum"]),
];

/// Finds a currency by code (any case), sign or name.
pub(crate) fn lookup(name: &str) -> Option<&'static Currency> {
    let lower = name.to_lowercase();
    let singular = lower.strip_suffix('s').unwrap_or(&lower);
    CURRENCIES.iter().find(|c| {
        c.code.eq_ignore_ascii_case(name)
            || c.signs.contains(&name)
            || c.names.contains(&lower.as_str())
            || c.names.contains(&singular)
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
    fn names_are_unique() {
        for c in CURRENCIES {
            for name in c.signs.iter().chain(c.names).chain([&c.code]) {
                assert_eq!(lookup(name).unwrap().code, c.code, "{name}");
            }
        }
        assert_eq!(lookup("euros").unwrap().code, "EUR");
    }
}
