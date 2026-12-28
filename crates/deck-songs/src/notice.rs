//! Who is credited for the recognition of songs, and that Shazam and Apple have no part in this app.
//!
//! [`NOTICE_SUMMARY`] is for a page to show, and [`NOTICE`] is what it refers to. The summary says
//! nothing that the full notice does not say; the README has the same credits.

/// Where the full notice is, from the root of the repository.
pub const NOTICE_FILE: &str = "crates/deck-songs/data/NOTICE.txt";

/// The full notice: what the signature and the requests were written from. Its lines are broken for a
/// font of fixed width.
pub const NOTICE: &str = include_str!("../data/NOTICE.txt");

/// The notice in short, as two paragraphs. It names [`NOTICE_FILE`].
pub const NOTICE_SUMMARY: &str = "\
Songs are recognized with the service of Shazam. Rizzy Deck is not affiliated with or endorsed by Shazam \
or Apple. Shazam is a trademark of Apple Inc.

The code is this project's own. Credits for how the method works: Avery Li-Chun Wang's paper of 2003, \
shazam-for-real by AlekseyMartynov (ISC license), shazamio-core and ShazamIO (MIT license). \
Full notice: crates/deck-songs/data/NOTICE.txt";

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_summary_names_the_file_of_the_full_notice() {
        assert!(NOTICE_SUMMARY.ends_with(NOTICE_FILE));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let file = std::fs::read_to_string(root.join(NOTICE_FILE)).unwrap();
        assert_eq!(file, NOTICE);
    }

    #[test]
    fn the_summary_stays_short() {
        assert!(NOTICE_SUMMARY.chars().count() <= 500);
        assert_eq!(NOTICE_SUMMARY.lines().count(), 3);
    }

    #[test]
    fn the_summary_credits_who_the_full_notice_credits() {
        for name in [
            "Avery Li-Chun Wang",
            "shazam-for-real by AlekseyMartynov",
            "shazamio-core",
            "ShazamIO",
            "ISC license",
            "MIT license",
            "Shazam is a trademark of Apple Inc.",
        ] {
            assert!(NOTICE_SUMMARY.contains(name), "{name} in the summary");
            assert!(NOTICE.contains(name), "{name} in the full notice");
        }
        assert!(NOTICE_SUMMARY.contains("not affiliated with or endorsed by Shazam or Apple"));
    }
}
