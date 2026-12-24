//! Telling addresses from other text, such as "example.com", "localhost:3000" or "192.168.1.1/admin".

use std::net::Ipv4Addr;
use url::{Host, Url};

/// An address found in the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// The complete address, with its scheme and with international host names in their ASCII form.
    pub url: String,
    /// Whether it can hardly be anything else. "main.rs" could be a file name as well as a Serbian
    /// site, so it is not certain.
    pub certain: bool,
}

/// Generic top-level domains accepted in an address without a scheme, next to all [`COUNTRIES`]. The
/// rest of the more than 1000 needs "https://".
const GENERIC: &[&str] = &[
    "com",
    "net",
    "org",
    "edu",
    "gov",
    "mil",
    "int",
    "info",
    "biz",
    "name",
    "pro",
    "app",
    "dev",
    "page",
    "new",
    "blog",
    "shop",
    "store",
    "online",
    "site",
    "website",
    "web",
    "tech",
    "cloud",
    "games",
    "game",
    "live",
    "news",
    "xyz",
    "wiki",
    "design",
    "art",
    "studio",
    "media",
    "video",
    "social",
    "chat",
    "community",
    "group",
    "team",
    "work",
    "tools",
    "software",
    "systems",
    "network",
    "digital",
    "agency",
    "company",
    "email",
    "link",
    "click",
    "space",
    "world",
    "life",
    "today",
    "zone",
    "run",
    "rocks",
    "foundation",
    "academy",
    "education",
    "museum",
    "travel",
    "jobs",
    "mobi",
    "asia",
    "cat",
    "eus",
    "berlin",
    "london",
    "nyc",
    "google",
    "youtube",
    "ing",
    "how",
    "ink",
    "icu",
    "top",
    "vip",
    "club",
    "fun",
    "host",
    "build",
    "codes",
    "computer",
    "engineer",
    "finance",
    "guide",
    "help",
    "health",
    "photos",
    "pictures",
    "support",
    "watch",
    "audio",
    "stream",
    "money",
    "bank",
    "market",
    "coop",
    "aero",
];

/// The country domains, which are all two-letter ones that exist (IANA, December 2026).
const COUNTRIES: &str = "\
    ac ad ae af ag ai al am ao aq ar as at au aw ax az ba bb bd be bf bg bh bi bj bm bn bo br \
    bs bt bv bw by bz ca cc cd cf cg ch ci ck cl cm cn co cr cu cv cw cx cy cz de dj dk dm do \
    dz ec ee eg er es et eu fi fj fk fm fo fr ga gb gd ge gf gg gh gi gl gm gn gp gq gr gs gt \
    gu gw gy hk hm hn hr ht hu id ie il im in io iq ir is it je jm jo jp ke kg kh ki km kn kp \
    kr kw ky kz la lb lc li lk lr ls lt lu lv ly ma mc md me mg mh mk ml mm mn mo mp mq mr ms \
    mt mu mv mw mx my mz na nc ne nf ng ni nl no np nr nu nz om pa pe pf pg ph pk pl pm pn pr \
    ps pt pw py qa re ro rs ru rw sa sb sc sd se sg sh si sj sk sl sm sn so sr ss st su sv sx \
    sy sz tc td tf tg th tj tk tl tm tn to tr tt tv tw tz ua ug uk us uy uz va vc ve vg vi vn \
    vu wf ws ye yt za zm zw";

/// Country domains that are also common file extensions.
const EXTENSIONS: &[&str] = &[
    "rs", "md", "py", "sh", "pl", "cc", "ml", "ps", "so", "mk", "pm", "tf", "mm",
];

/// Endings of names in a private network, where there is rarely a certificate.
const PRIVATE: &[&str] = &[
    "localhost",
    "local",
    "lan",
    "internal",
    "home",
    "test",
    "arpa",
];

/// Reads `text` as an address, if it looks like one.
pub fn detect(text: &str) -> Option<Address> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = text.split_once("://") {
        // What any program may register, such as "steam://run/1"; the system decides.
        if !is_scheme(scheme) || rest.is_empty() {
            return None;
        }
        let url = Url::parse(text).ok()?;
        return Some(Address {
            url: url.into(),
            certain: true,
        });
    }
    if let Some(address) = text.strip_prefix("mailto:") {
        return address.contains('@').then(|| Address {
            url: text.to_owned(),
            certain: true,
        });
    }

    let end = text.find(['/', '?', '#']).unwrap_or(text.len());
    let (authority, rest) = text.split_at(end);
    if authority.is_empty() || authority.contains(['@', '\\', '%', '<', '>', '"']) {
        return None;
    }
    let (host, port) = split_port(authority)?;
    let has_more = port.is_some() || !rest.is_empty();
    let (scheme, certain) = judge(host, port, has_more)?;
    let url = Url::parse(&format!("{scheme}://{text}")).ok()?;
    // The parser accepts more spellings of numbers as IPv4 addresses, such as "1.2".
    if let Some(Host::Ipv4(ip)) = url.host()
        && host.parse::<Ipv4Addr>() != Ok(ip)
    {
        return None;
    }
    Some(Address {
        url: url.into(),
        certain,
    })
}

/// Whether this is the name of a scheme. One letter is a Windows drive.
pub(crate) fn is_scheme(text: &str) -> bool {
    text.len() >= 2
        && text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn split_port(authority: &str) -> Option<(&str, Option<u16>)> {
    let after = if authority.starts_with('[') {
        authority.find(']')? + 1
    } else {
        0
    };
    match authority[after..].find(':') {
        None => Some((authority, None)),
        Some(at) => {
            let port = &authority[after + at + 1..];
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((&authority[..after + at], Some(port.parse().ok()?)))
        }
    }
}

/// The scheme to assume for a host, and whether it is certain that it is one.
fn judge(host: &str, port: Option<u16>, has_more: bool) -> Option<(&'static str, bool)> {
    let secure = |local: bool| {
        if local && port != Some(443) || port == Some(80) {
            "http"
        } else {
            "https"
        }
    };
    if host.starts_with('[') {
        return Some((secure(true), true));
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let local = ip.is_loopback() || ip.is_private() || ip.is_link_local() || port.is_some();
        return Some((secure(local), true));
    }
    let lower = host.strip_suffix('.').unwrap_or(host).to_lowercase();
    let labels: Vec<&str> = lower.split('.').collect();
    let fine = |label: &&str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    };
    if !labels.iter().all(fine) {
        return None;
    }
    let top = *labels.last()?;
    if PRIVATE.contains(&top) && (labels.len() > 1 || top == "localhost") {
        return Some((secure(true), true));
    }
    if labels.len() == 1 {
        // A machine in the local network, such as "nas:8080". "note:5" is not one.
        let named = lower.starts_with(char::is_alphabetic);
        return (named && port.is_some_and(|port| port >= 80)).then_some(("http", false));
    }
    let known = if top.is_ascii() {
        let country = COUNTRIES.split(' ').any(|country| country == top);
        country || GENERIC.contains(&top) || top.starts_with("xn--")
    } else {
        top.chars().all(char::is_alphabetic) && top.chars().count() >= 2
    };
    if !known {
        return None;
    }
    let maybe_file = labels.len() == 2 && !has_more && EXTENSIONS.contains(&top);
    Some((secure(false), !maybe_file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Option<String> {
        detect(text).map(|address| address.url)
    }

    #[test]
    fn addresses_get_a_scheme() {
        for (text, expected) in [
            ("example.com", "https://example.com/"),
            ("Example.COM/Path?q=1#x", "https://example.com/Path?q=1#x"),
            ("docs.rs", "https://docs.rs/"),
            ("example.com:8443/a", "https://example.com:8443/a"),
            ("example.com:80", "http://example.com:80/"),
            ("localhost", "http://localhost/"),
            ("localhost:3000", "http://localhost:3000/"),
            ("localhost:3000/a b", ""),
            ("api.localhost:3000", "http://api.localhost:3000/"),
            ("nas:8080/ui", "http://nas:8080/ui"),
            ("printer.local", "http://printer.local/"),
            ("192.168.1.1", "http://192.168.1.1/"),
            ("1.1.1.1", "https://1.1.1.1/"),
            ("[::1]:3000", "http://[::1]:3000/"),
            ("münchen.de", "https://xn--mnchen-3ya.de/"),
            ("https://example.com", "https://example.com/"),
            ("steam://run/440", "steam://run/440"),
            ("mailto:a@example.com", "mailto:a@example.com"),
        ] {
            // "http://…:80/" loses its default port.
            let expected = expected.replace("com:80/", "com/");
            assert_eq!(url(text).unwrap_or_default(), expected, "{text}");
        }
    }

    #[test]
    fn other_text_is_left_alone() {
        for text in [
            "",
            "firefox",
            "3.14",
            "1.2.3",
            "12:30",
            "note:5",
            "foo.txt",
            "a.b.unknown",
            "std::fs",
            "C://x",
            "://x",
            "e.g.",
            "a@example.com",
            "-a.com",
            "..",
            "10.5:1",
            "x:y",
            "https://",
            "1+1",
            "/etc/hosts",
            "300.1.1.1",
            "localhost:99999",
            "main.go",
            "backup.db",
            "app.rb",
            "Main.kt",
            "x.cs",
            "lib.ts",
            "a.tar.xz",
        ] {
            assert_eq!(url(text), None, "{text}");
        }
    }

    #[test]
    fn file_names_are_uncertain() {
        assert!(!detect("main.rs").unwrap().certain);
        assert!(detect("www.main.rs").unwrap().certain);
        assert!(detect("docs.rs/url").unwrap().certain);
        assert!(!detect("nas:8080").unwrap().certain);
        assert!(detect("example.com").unwrap().certain);
        for text in ["bbc.co.uk", "twitch.tv", "last.fm", "heise.de"] {
            assert!(detect(text).unwrap().certain, "{text}");
        }
        assert_eq!(COUNTRIES.split(' ').count(), 248);
        assert!(COUNTRIES.split(' ').all(|country| country.len() == 2));
        assert!(EXTENSIONS.iter().all(|e| COUNTRIES.contains(e)));
    }
}
