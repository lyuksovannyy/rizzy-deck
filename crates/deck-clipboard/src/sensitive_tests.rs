use super::*;

/// A header with an algorithm, a payload and a signature, none of which is real.
const JWT: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.\
                   dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";

fn masked(text: &str) -> String {
    let masked = Masked::new(text);
    for range in &masked.hidden {
        assert!(masked.text[range.clone()].chars().all(|c| c == DOT));
    }
    let dots = masked.text.matches(DOT).count();
    let hidden = masked.hidden.iter().map(|range| range.len()).sum::<usize>();
    assert_eq!(
        hidden,
        dots * DOT.len_utf8(),
        "every dot is one of a spoiler"
    );
    masked.text
}

fn kinds(text: &str) -> Vec<What> {
    find(text).iter().map(|span| span.what).collect()
}

/// A made-up token: in parts, so that no scanner takes this file for a leak.
fn token(prefix: &str, rest: &str) -> String {
    format!("{prefix}{rest}")
}

#[test]
fn of_an_address_only_the_start_and_the_end_are_shown() {
    for (text, shown) in [
        ("john.doe@example.com", "jo•••••@•••••.com"),
        ("johnny@mail.example.co.uk", "jo•••••@•••••.uk"),
        // The number of dots says nothing.
        ("a.very.long.name.indeed@x.org", "a.•••••@•••••.org"),
        ("maria@example.com", "m•••••@•••••.com"),
        ("ana@example.com", "a•••••@•••••.com"),
        // Of a short one nothing is left that helps to guess it.
        ("jo@example.com", "•••••@•••••.com"),
        ("j@x.io", "•••••@•••••.io"),
        // A last part of its own says who it is.
        ("maria@meyer.family", "m•••••@•••••"),
        ("jörg.müller@exämple.de", "jö•••••@•••••.de"),
        ("jane+shop@example.com", "j•••••@•••••.com"),
        ("janine+shop@example.com", "ja•••••@•••••.com"),
        // The tag does not make a short name a long one.
        ("jo+news@example.com", "•••••@•••••.com"),
        ("j+shop@example.com", "•••••@•••••.com"),
        ("+shop@example.com", "•••••@•••••.com"),
        ("maria@example.xn--p1ai", "m•••••@•••••"),
    ] {
        assert_eq!(masked(text), shown, "{text}");
        assert_eq!(kinds(text), [What::Email], "{text}");
    }
}

#[test]
fn only_the_address_is_hidden_in_a_longer_text() {
    for (text, shown) in [
        (
            "Write to maria@example.com, or call.",
            "Write to m•••••@•••••.com, or call.",
        ),
        (
            "<john.doe@example.com>;ana@example.org.",
            "<jo•••••@•••••.com>;a•••••@•••••.org.",
        ),
        (
            "mailto:maria@example.com?subject=x",
            "mailto:m•••••@•••••.com?subject=x",
        ),
        (
            "https://x.org/?mail=maria@example.com&a=1",
            "https://x.org/?mail=m•••••@•••••.com&a=1",
        ),
        ("maria@example.com:Passw0rd", "m•••••@•••••.com:Passw0rd"),
        (
            "maria@example.com:Passw0rd/1",
            "m•••••@•••••.com:Passw0rd/1",
        ),
        (
            "maria@example.com:https://example.com/u/1.git",
            "m•••••@•••••.com:https://example.com/u/1.git",
        ),
        // Lists of sites and addresses.
        (
            "https://example.com,maria@example.com",
            "https://example.com,m•••••@•••••.com",
        ),
        (
            "https://acme.com;john.doe@acme.com",
            "https://acme.com;jo•••••@•••••.com",
        ),
        (
            "https://acme.com|john.doe@acme.com",
            "https://acme.com|jo•••••@•••••.com",
        ),
        (
            "(https://example.com),maria@example.com",
            "(https://example.com),m•••••@•••••.com",
        ),
        // In a link.
        (
            "https://example.org/unsubscribe?email=john.doe%40example.com",
            "https://example.org/unsubscribe?email=jo•••••%40•••••.com",
        ),
        (
            "https://x.org/?to=%3Cjo%40example.com%3E&a=1",
            "https://x.org/?to=%3C•••••%40•••••.com%3E&a=1",
        ),
        (
            "https://x.org/?to=jane%2Bshop%40example.com",
            "https://x.org/?to=j•••••%40•••••.com",
        ),
        (
            "https://me%40example.com:hunter2@host.org",
            "https://•••••%40•••••.com:••••••••@host.org",
        ),
        ("联系 maria@example.com。", "联系 m•••••@•••••.com。"),
        ("maria@example.com-old", "m•••••@•••••.com-old"),
        (
            "Grüße von maria@example.com 🎉",
            "Grüße von m•••••@•••••.com 🎉",
        ),
    ] {
        assert_eq!(masked(text), shown);
    }
}

#[test]
fn what_only_looks_like_an_address_is_left_alone() {
    for text in [
        "me@localhost",
        "@name",
        "a @ b.com",
        "icon@2x.png",
        "logo@3x.webp",
        "icon@1.5x.png",
        "Icon-20@2x-1.png",
        "icon%402x.png",
        "systemctl restart getty@tty1.service",
        "wg-quick@wg0.service",
        "user@1000.service",
        "modprobe@fuse.service.d/override.conf",
        "https://registry.example.org/%40scope%2Fpackage",
        "https://social.example/%40someone%40mastodon.social",
        "npm i react@18.2.0",
        "@scope/package@1.2.3-beta.1",
        "git@github.com:someone/something.git",
        "git clone deploy@git.example.com:team/app.git",
        "git@example.com:~someone/app",
        "ssh deploy@build.example.com",
        "$ ssh -p 22 deploy@build.example.com",
        "sudo rsync -a . me@host.example.com:backup",
        "https://me@example.com/path",
        "@someone@mastodon.social",
        "https://medium.com/@someone/a-title",
        "@media (min-width: 10px) { a.b { } }",
        "user@.com",
        "x@y",
    ] {
        assert_eq!(kinds(text), [], "{text}");
        assert_eq!(masked(text), text);
    }
}

#[test]
fn private_keys_keep_their_first_and_last_line() {
    for label in [
        "PRIVATE KEY",
        "RSA PRIVATE KEY",
        "OPENSSH PRIVATE KEY",
        "ENCRYPTED PRIVATE KEY",
    ] {
        let text = format!(
            "my key:\n-----BEGIN {label}-----\nMIIEvQIBADANBgkqhkiG9w0\nBAQEFAASC\n-----END {label}-----\nend"
        );
        let shown =
            format!("my key:\n-----BEGIN {label}-----\n••••••••\n-----END {label}-----\nend");
        assert_eq!(masked(&text), shown);
        assert_eq!(kinds(&text), [What::PrivateKey]);
    }
    let armored = "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nlQOYBF\n=abc\n-----END PGP PRIVATE KEY BLOCK-----";
    assert!(!masked(armored).contains("lQOYBF"));
    // In a JSON file it is one line.
    let json = r#"{"key": "-----BEGIN PRIVATE KEY-----\nMIIEvQ\n-----END PRIVATE KEY-----\n"}"#;
    assert!(!masked(json).contains("MIIEvQ"));
    // Without its end, everything behind it.
    let cut = "-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIIvPYQ6k3tWn1h0Dq\nqGSM49";
    assert_eq!(masked(cut), "-----BEGIN EC PRIVATE KEY-----\n••••••••");

    for text in [
        "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkq\n-----END PUBLIC KEY-----",
        "-----BEGIN CERTIFICATE-----\nMIIDdzCCAl+g\n-----END CERTIFICATE-----",
        "A file that starts with -----BEGIN PRIVATE KEY----- is a key.",
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJ7Q me@laptop",
    ] {
        assert_eq!(kinds(text), [], "{text}");
    }
}

#[test]
fn tokens_of_known_shapes_keep_their_prefix() {
    let long = "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8";
    for (prefix, rest) in [
        ("ghp_", long),
        ("gho_", long),
        ("ghs_", long),
        ("github_pat_", "11ABCDEFG0abcdefghijkl_A1b2C3d4E5f6G7h8I9j0"),
        ("sk-", "abcdEFGH1234ijklMNOP5678qrstUVWX"),
        ("sk-", "ant-api03-A1b2C3d4E5f6G7h8I9j0-K1l2M3n4_O5p6Q7r8AA"),
        ("sk-", "proj-Ab1_Cd2-Ef3_Gh4-Ij5_Kl6-Mn7_Op8-Qr9_St0-Uv1"),
        ("sk_live_", "A1b2C3d4E5f6G7h8I9j0K1l2"),
        ("xoxb-", "123456789012-1234567890123-AbCdEfGhIjKlMnOpQr12"),
        (
            "xoxp-",
            "123456789012-123456789012-123456789012-a1b2c3d4e5f6a7b8",
        ),
        ("AKIA", "IOSFODNN7EXAMPLE"),
        ("glpat-", "A1b2C3d4E5f6G7h8I9j-"),
        ("AIza", "SyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q"),
        ("npm_", long),
    ] {
        let text = token(prefix, rest);
        assert_eq!(masked(&text), format!("{prefix}••••••••"), "{text}");
        let line = format!("export TOKEN=\"{text}\" # mine");
        assert_eq!(kinds(&line), [What::Token], "{line}");
        assert_eq!(
            masked(&line),
            format!("export TOKEN=\"{prefix}••••••••\" # mine")
        );
        assert!(masked(&format!("It is {text}.")).ends_with("•."), "{text}");
    }
}

#[test]
fn web_tokens_are_known_by_their_header() {
    assert_eq!(masked(JWT), "eyJ••••••••");
    let header = format!("Authorization: Bearer {JWT}\nAccept: */*");
    assert_eq!(
        masked(&header),
        "Authorization: Bearer eyJ••••••••\nAccept: */*"
    );
    for text in [
        // JSON that is no header, and one part alone.
        "eyJhIjoxfQ.eyJhIjoxfQ.abc",
        "eyJhbGciOiJIUzI1NiJ9",
        "eyJ",
        "keyJ.a.b",
    ] {
        assert_eq!(kinds(text), [], "{text}");
    }
}

#[test]
fn card_numbers_keep_their_last_digits() {
    for (text, shown) in [
        ("4111 1111 1111 1111", "••••••••1111"),
        ("4111-1111-1111-1111", "••••••••1111"),
        ("5555555555554444", "••••••••4444"),
        ("3782 822463 10005", "••••••••0005"),
        ("6011111111111117", "••••••••1117"),
        ("3530111333300000", "••••••••0000"),
        (
            "Card: 4242 4242 4242 4242 12/27 123.",
            "Card: ••••••••4242 12/27 123.",
        ),
        ("1 4242424242424242", "1 ••••••••4242"),
    ] {
        assert_eq!(masked(text), shown);
        assert_eq!(kinds(text), [What::Card], "{text}");
    }
    for text in [
        // The check digit is wrong.
        "4111 1111 1111 1112",
        // Too many digits, or a part of something else.
        "41111111111111111111",
        "id-4111111111111111",
        "4111111111111111a",
        "0.4111111111111111",
        "4111-1111-1111-1111-1111",
        // No groups of a card.
        "41 11 11 11 11 11 11 11",
        // No issuer has these.
        "1234567812345670",
        "0000 0000 0000 0000",
        "+49 170 1234567",
        "1735171200000000",
        "978-3-16-148410-0",
    ] {
        assert_eq!(kinds(text), [], "{text}");
    }
}

#[test]
fn a_password_in_an_address_is_hidden() {
    assert_eq!(
        masked("postgres://admin:hunter2@db.example.com:5432/app"),
        "postgres://admin:••••••••@db.example.com:5432/app"
    );
    for password in [
        "p@ss",
        "$tr0ngPass",
        "$ecret99",
        "{hunter2",
        "${hunter2",
        "$",
        "${PASSWORD:-hunter2}",
        // These should have been encoded.
        "pa/ss",
        "pa?ss",
        "pa#ss",
        "a,b;c|d",
    ] {
        assert_eq!(
            masked(&format!("https://me:{password}@example.com")),
            "https://me:••••••••@example.com"
        );
    }
    assert_eq!(
        masked("https://me:hunter2@example.com/@someone"),
        "https://me:••••••••@example.com/@someone"
    );
    for text in [
        "https://example.com:8080/a@b",
        "http://[::1]:8080/a@b",
        "http://localhost:${PORT}/a@b",
        "https://me:${PASSWORD}@example.com",
        "https://me:$PASSWORD@example.com",
        "https://me:{password}@example.com",
        "https://me:{{ password }}@example.com",
        "https://me:{{password}}@example.com",
        "https://example.com/a:b@c",
    ] {
        assert_eq!(kinds(text), [], "{text}");
    }
}

/// Chinese, Japanese and Thai have no spaces between words.
#[test]
fn letters_of_other_scripts_may_stand_next_to_a_token() {
    let key = token("ghp_", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
    for (text, shown) in [
        (format!("令牌{key}是我的"), "令牌ghp_••••••••是我的"),
        (format!("トークン{JWT}です"), "トークンeyJ••••••••です"),
        ("卡号4111111111111111。".into(), "卡号••••••••1111。"),
        ("บัตร4111 1111 1111 1111ของฉัน".into(), "บัตร••••••••1111ของฉัน"),
    ] {
        assert_eq!(masked(&text), shown);
    }
}

#[test]
fn ordinary_text_is_not_touched() {
    for text in [
        "",
        "Quarterly report, final version",
        "correct horse battery staple",
        "743c034a1b2c3d4e5f60718293a4b5c6d7e8f901",
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "123e4567-e89b-12d3-a456-426614174000",
        "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=",
        "sk-cube-grid-animation-wrapper-2",
        "task-A1b2C3d4E5f6G7h8I9j0K1l2",
        "sk-learn and ghp_short, AKIA",
        "let ghp_token = std::env::var(\"GHP_TOKEN\")?;",
        "ASIAPACIFICREGIONAL",
        "1, 2, 3 and 40000000000",
        "2026-12-26 10:00:00",
        "https://docs.rs/serde/latest/serde/trait.Serialize.html",
        "password: hunter2",
    ] {
        assert_eq!(kinds(text), [], "{text}");
        assert_eq!(Masked::new(text), Masked::plain(text, text.len()));
    }
}

#[test]
fn several_are_found_in_order_and_never_twice() {
    let key = token("ghp_", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
    let text = format!("4111 1111 1111 1111 {key} maria@example.com https://x:{key}@h.org");
    assert_eq!(
        kinds(&text),
        [What::Card, What::Token, What::Email, What::UrlPassword]
    );
    assert_eq!(
        masked(&text),
        "••••••••1111 ghp_•••••••• m•••••@•••••.com https://x:••••••••@h.org"
    );
}

#[test]
fn a_start_shows_nothing_of_what_goes_on_behind_it() {
    let email = "maria.meyer@example.com";
    let text = format!("0123456789 {email} and more");
    for most in 11..11 + email.len() {
        let start = Masked::start(&text, most, false).text;
        assert!(!start.contains("mari"), "{start}");
    }
    assert_eq!(Masked::start(&text, 10, false).text, "0123456789");
    assert_eq!(Masked::start(&text, 4, false).text, "0123");
    // Longer than what is looked at behind the start.
    let payload = "A1b2".repeat(2000);
    let long = JWT.replacen("eyJzdWIi", &format!("eyJzdWIi{payload}"), 1);
    assert_eq!(Masked::start(&long, 200, false).text, "eyJ••••••••");
    assert_eq!(Masked::start(&long[..4000], 4000, true).text, "eyJ••••••••");
    // The text ends in the middle of a token: too close to its end nothing is shown.
    let cut = format!("{} {}", "word ".repeat(1000), &email[..15]);
    let start = Masked::start(&cut, cut.len(), true).text;
    assert!(start.starts_with("word") && !start.contains("maria"));
}

#[test]
fn a_secret_is_the_same_dots_whatever_it_is() {
    assert_eq!(Masked::secret().text, "••••••••");
    let secret = Masked::secret();
    assert_eq!(secret.hidden.len(), 1);
    assert_eq!(secret.hidden[0], 0..secret.text.len());
    let shown = format!("{:?} {:?}", Masked::plain("hunter2", 99), find("a@b.com"));
    assert!(!shown.contains("hunter2"));
}

/// Rows are masked while the list is drawn.
#[test]
fn a_long_text_does_not_take_long() {
    let mut texts = [
        "a@",
        "eyJ",
        "sk-",
        "4111 ",
        "://a:b@",
        "-----BEGIN ",
        "x@y.com ",
        "x%40y.com",
        "://a:b/@",
    ]
    .map(|part| part.repeat(40_000 / part.len()))
    .to_vec();
    texts.push("some words and maria@example.com\n".repeat(30_000));
    let started = std::time::Instant::now();
    for text in &texts {
        std::hint::black_box(Masked::new(text));
    }
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}
