//! The languages that text can be read in.
//!
//! A language is known by its BCP-47 tag, such as `uk` or `zh-Hant`, whatever the engine calls it. The
//! table has every modern language that Tesseract has data for.

use std::fmt;

/// The tag of a language.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tag(String);

impl Tag {
    /// From a tag of a person or a system. One of a known language gets its short form, so `uk-UA`
    /// and `uk_UA` are `uk`, and `zh-TW` is `zh-Hant`. Any other stays as it is.
    pub fn new(tag: &str) -> Self {
        let known = Language::of_tag(tag).map(|language| language.tag);
        Self(known.unwrap_or(tag).to_owned())
    }

    /// The tag itself.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// What is known about the language.
    pub fn language(&self) -> Option<&'static Language> {
        Language::of_tag(&self.0)
    }

    /// The English name of the language, or the tag of an unknown one.
    pub fn name(&self) -> &str {
        self.language().map_or(&self.0, |language| language.name)
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A language that can be read.
#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    /// Its tag.
    pub tag: &'static str,
    /// What Tesseract calls it, and its data file.
    pub tesseract: &'static str,
    /// Its English name.
    pub name: &'static str,
    /// Its name in itself, by which others find it.
    pub own_name: &'static str,
}

impl Language {
    /// All of them, by their English names.
    pub fn all() -> &'static [Self] {
        LANGUAGES
    }

    /// The one that a tag means, also one with a region or in the form of a POSIX locale.
    pub fn of_tag(tag: &str) -> Option<&'static Self> {
        // `sr_RS.UTF-8@latin`
        let (tag, modifier) = tag.split_once('@').unwrap_or((tag, ""));
        let tag = tag.split('.').next().unwrap_or(tag);
        let mut parts = tag.split(['-', '_']);
        let primary = parts.next()?.to_ascii_lowercase();
        let primary = match primary.as_str() {
            "no" | "nn" => "nb",
            "iw" => "he",
            "in" => "id",
            "ji" => "yi",
            "tl" => "fil",
            "ku" => "kmr",
            "cmn" => "zh",
            other => other,
        };
        let rest: Vec<String> = parts.map(str::to_ascii_lowercase).collect();
        let has = |names: &[&str]| rest.iter().any(|part| names.contains(&part.as_str()));
        let script = match primary {
            "zh" if has(&["hant"]) => "-Hant",
            "zh" if has(&["hans"]) => "-Hans",
            "zh" if has(&["tw", "hk", "mo"]) => "-Hant",
            "zh" => "-Hans",
            "sr" if has(&["latn"]) || modifier.eq_ignore_ascii_case("latin") => "-Latn",
            "az" | "uz" if has(&["cyrl"]) || modifier.eq_ignore_ascii_case("cyrillic") => "-Cyrl",
            _ => "",
        };
        (LANGUAGES.iter()).find(|known| known.tag.strip_prefix(primary) == Some(script))
    }

    /// The one that Tesseract calls this.
    pub fn of_tesseract(code: &str) -> Option<&'static Self> {
        LANGUAGES.iter().find(|language| language.tesseract == code)
    }

    /// Whether it is written in Chinese characters or kana, without spaces between the words.
    /// Tesseract has to know these first when there are several.
    pub fn is_dense(&self) -> bool {
        matches!(self.tag, "ja" | "zh-Hans" | "zh-Hant")
    }
}

/// The languages to suggest to somebody who chose none: those that their system is set to. They are
/// for the person to confirm, because the one in the picture may be another.
pub fn suggestions() -> Vec<Tag> {
    let value = |name: &str| std::env::var(name).unwrap_or_default();
    let mut parts: Vec<(String, String)> = (std::env::vars_os())
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| name.starts_with("LC_"))
        .collect();
    parts.sort();
    let locales = [value("LANGUAGE"), value("LC_ALL"), value("LANG")];
    let locales = locales
        .into_iter()
        .chain(parts.into_iter().map(|(_, value)| value));
    suggest(locales)
}

fn suggest(locales: impl IntoIterator<Item = String>) -> Vec<Tag> {
    let mut tags: Vec<Tag> = Vec::new();
    for locale in locales {
        // LANGUAGE has several.
        for language in locale.split(':').filter_map(Language::of_tag) {
            let tag = Tag(language.tag.to_owned());
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    }
    tags
}

const fn l(
    tag: &'static str,
    tesseract: &'static str,
    name: &'static str,
    own_name: &'static str,
) -> Language {
    Language {
        tag,
        tesseract,
        name,
        own_name,
    }
}

#[rustfmt::skip]
const LANGUAGES: &[Language] = &[
    l("af", "afr", "Afrikaans", "Afrikaans"),
    l("sq", "sqi", "Albanian", "Shqip"),
    l("am", "amh", "Amharic", "አማርኛ"),
    l("ar", "ara", "Arabic", "العربية"),
    l("hy", "hye", "Armenian", "Հայերեն"),
    l("as", "asm", "Assamese", "অসমীয়া"),
    l("az", "aze", "Azerbaijani", "Azərbaycanca"),
    l("az-Cyrl", "aze_cyrl", "Azerbaijani (Cyrillic)", "Азәрбајҹанҹа"),
    l("eu", "eus", "Basque", "Euskara"),
    l("be", "bel", "Belarusian", "Беларуская"),
    l("bn", "ben", "Bengali", "বাংলা"),
    l("bs", "bos", "Bosnian", "Bosanski"),
    l("br", "bre", "Breton", "Brezhoneg"),
    l("bg", "bul", "Bulgarian", "Български"),
    l("my", "mya", "Burmese", "မြန်မာ"),
    l("ca", "cat", "Catalan", "Català"),
    l("ceb", "ceb", "Cebuano", "Cebuano"),
    l("chr", "chr", "Cherokee", "ᏣᎳᎩ"),
    l("zh-Hans", "chi_sim", "Chinese (Simplified)", "简体中文"),
    l("zh-Hant", "chi_tra", "Chinese (Traditional)", "繁體中文"),
    l("co", "cos", "Corsican", "Corsu"),
    l("hr", "hrv", "Croatian", "Hrvatski"),
    l("cs", "ces", "Czech", "Čeština"),
    l("da", "dan", "Danish", "Dansk"),
    l("dv", "div", "Dhivehi", "ދިވެހި"),
    l("nl", "nld", "Dutch", "Nederlands"),
    l("dz", "dzo", "Dzongkha", "རྫོང་ཁ"),
    l("en", "eng", "English", "English"),
    l("eo", "epo", "Esperanto", "Esperanto"),
    l("et", "est", "Estonian", "Eesti"),
    l("fo", "fao", "Faroese", "Føroyskt"),
    l("fil", "fil", "Filipino", "Filipino"),
    l("fi", "fin", "Finnish", "Suomi"),
    l("fr", "fra", "French", "Français"),
    l("gl", "glg", "Galician", "Galego"),
    l("ka", "kat", "Georgian", "ქართული"),
    l("de", "deu", "German", "Deutsch"),
    l("el", "ell", "Greek", "Ελληνικά"),
    l("grc", "grc", "Greek (Ancient)", "Ἑλληνική"),
    l("gu", "guj", "Gujarati", "ગુજરાતી"),
    l("ht", "hat", "Haitian Creole", "Kreyòl ayisyen"),
    l("he", "heb", "Hebrew", "עברית"),
    l("hi", "hin", "Hindi", "हिन्दी"),
    l("hu", "hun", "Hungarian", "Magyar"),
    l("is", "isl", "Icelandic", "Íslenska"),
    l("id", "ind", "Indonesian", "Bahasa Indonesia"),
    l("iu", "iku", "Inuktitut", "ᐃᓄᒃᑎᑐᑦ"),
    l("ga", "gle", "Irish", "Gaeilge"),
    l("it", "ita", "Italian", "Italiano"),
    l("ja", "jpn", "Japanese", "日本語"),
    l("jv", "jav", "Javanese", "Jawa"),
    l("kn", "kan", "Kannada", "ಕನ್ನಡ"),
    l("kk", "kaz", "Kazakh", "Қазақша"),
    l("km", "khm", "Khmer", "ខ្មែរ"),
    l("ko", "kor", "Korean", "한국어"),
    l("kmr", "kmr", "Kurdish (Kurmanji)", "Kurmancî"),
    l("ky", "kir", "Kyrgyz", "Кыргызча"),
    l("lo", "lao", "Lao", "ລາວ"),
    l("la", "lat", "Latin", "Latina"),
    l("lv", "lav", "Latvian", "Latviešu"),
    l("lt", "lit", "Lithuanian", "Lietuvių"),
    l("lb", "ltz", "Luxembourgish", "Lëtzebuergesch"),
    l("mk", "mkd", "Macedonian", "Македонски"),
    l("ms", "msa", "Malay", "Bahasa Melayu"),
    l("ml", "mal", "Malayalam", "മലയാളം"),
    l("mt", "mlt", "Maltese", "Malti"),
    l("mi", "mri", "Māori", "Māori"),
    l("mr", "mar", "Marathi", "मराठी"),
    l("mn", "mon", "Mongolian", "Монгол"),
    l("ne", "nep", "Nepali", "नेपाली"),
    l("nb", "nor", "Norwegian", "Norsk"),
    l("oc", "oci", "Occitan", "Occitan"),
    l("or", "ori", "Odia", "ଓଡ଼ିଆ"),
    l("ps", "pus", "Pashto", "پښتو"),
    l("fa", "fas", "Persian", "فارسی"),
    l("pl", "pol", "Polish", "Polski"),
    l("pt", "por", "Portuguese", "Português"),
    l("pa", "pan", "Punjabi", "ਪੰਜਾਬੀ"),
    l("qu", "que", "Quechua", "Runasimi"),
    l("ro", "ron", "Romanian", "Română"),
    l("ru", "rus", "Russian", "Русский"),
    l("sa", "san", "Sanskrit", "संस्कृतम्"),
    l("gd", "gla", "Scottish Gaelic", "Gàidhlig"),
    l("sr", "srp", "Serbian", "Српски"),
    l("sr-Latn", "srp_latn", "Serbian (Latin)", "Srpski"),
    l("sd", "snd", "Sindhi", "سنڌي"),
    l("si", "sin", "Sinhala", "සිංහල"),
    l("sk", "slk", "Slovak", "Slovenčina"),
    l("sl", "slv", "Slovenian", "Slovenščina"),
    l("es", "spa", "Spanish", "Español"),
    l("su", "sun", "Sundanese", "Basa Sunda"),
    l("sw", "swa", "Swahili", "Kiswahili"),
    l("sv", "swe", "Swedish", "Svenska"),
    l("syr", "syr", "Syriac", "ܣܘܪܝܝܐ"),
    l("tg", "tgk", "Tajik", "Тоҷикӣ"),
    l("ta", "tam", "Tamil", "தமிழ்"),
    l("tt", "tat", "Tatar", "Татарча"),
    l("te", "tel", "Telugu", "తెలుగు"),
    l("th", "tha", "Thai", "ไทย"),
    l("bo", "bod", "Tibetan", "བོད་སྐད་"),
    l("ti", "tir", "Tigrinya", "ትግርኛ"),
    l("to", "ton", "Tongan", "Lea fakatonga"),
    l("tr", "tur", "Turkish", "Türkçe"),
    l("uk", "ukr", "Ukrainian", "Українська"),
    l("ur", "urd", "Urdu", "اردو"),
    l("ug", "uig", "Uyghur", "ئۇيغۇرچە"),
    l("uz", "uzb", "Uzbek", "Oʻzbekcha"),
    l("uz-Cyrl", "uzb_cyrl", "Uzbek (Cyrillic)", "Ўзбекча"),
    l("vi", "vie", "Vietnamese", "Tiếng Việt"),
    l("cy", "cym", "Welsh", "Cymraeg"),
    l("fy", "fry", "Western Frisian", "Frysk"),
    l("yi", "yid", "Yiddish", "ייִדיש"),
    l("yo", "yor", "Yoruba", "Yorùbá"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_table_is_in_order_and_has_each_once() {
        let all = Language::all();
        let mut names: Vec<&str> = all.iter().map(|language| language.name).collect();
        assert!(names.iter().all(|name| !name.is_empty()));
        // "Māori" belongs before "Marathi", which its bytes do not say.
        names.retain(|name| name.is_ascii());
        assert!(names.is_sorted(), "{names:?}");
        for language in all {
            assert_eq!(Language::of_tag(language.tag), Some(language));
            assert_eq!(Language::of_tesseract(language.tesseract), Some(language));
        }
        let codes: HashSet<_> = all.iter().map(|language| language.tesseract).collect();
        assert_eq!(codes.len(), all.len());
    }

    #[test]
    fn tags_and_locales_find_their_language() {
        for (tag, known) in [
            ("uk-UA", "uk"),
            ("uk_UA.UTF-8", "uk"),
            ("EN", "en"),
            ("pt-BR", "pt"),
            ("zh", "zh-Hans"),
            ("zh-CN", "zh-Hans"),
            ("zh_TW.UTF-8", "zh-Hant"),
            ("zh-Hant-HK", "zh-Hant"),
            ("zh-Hans-HK", "zh-Hans"),
            ("sr_RS@latin", "sr-Latn"),
            ("sr_RS.UTF-8@latin", "sr-Latn"),
            ("sr-Latn-RS", "sr-Latn"),
            ("sr", "sr"),
            ("nn_NO", "nb"),
            ("uz-Cyrl-UZ", "uz-Cyrl"),
        ] {
            assert_eq!(Tag::new(tag).as_str(), known, "{tag}");
        }
        for unknown in ["", "C", "C.UTF-8", "POSIX", "tlh", "-", "en1"] {
            assert_eq!(Language::of_tag(unknown), None, "{unknown}");
        }
        assert_eq!(Tag::new("tlh").name(), "tlh");
        assert_eq!(Tag::new("de-AT").name(), "German");
    }

    #[test]
    fn the_languages_of_the_system_are_suggested() {
        let suggest = |locales: &[&str]| {
            let tags = suggest(locales.iter().map(|&locale| locale.to_owned()));
            let tags: Vec<String> = tags.iter().map(Tag::to_string).collect();
            tags.join(" ")
        };
        assert_eq!(suggest(&["en_US.UTF-8", "uk_UA.UTF-8", "en_GB"]), "en uk");
        assert_eq!(suggest(&["de:fr:en", "C.UTF-8", ""]), "de fr en");
        assert_eq!(suggest(&["C", "POSIX"]), "");
    }
}
