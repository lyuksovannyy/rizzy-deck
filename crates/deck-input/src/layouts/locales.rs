//! The languages that the user has set in the system, the most important first.

use deck_layout::Language;

/// The languages of the user's locales. Empty if the system does not tell.
pub(super) fn locales() -> Vec<Language> {
    let mut languages = Vec::new();
    for language in system().iter().filter_map(|locale| Language::parse(locale)) {
        if !languages.contains(&language) {
            languages.push(language);
        }
    }
    languages
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn system() -> Vec<String> {
    from_environment(|name| std::env::var(name).ok())
}

/// A user who writes in several languages often has them in single categories, such as Dutch dates in an
/// English system.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn from_environment(get: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let names = [
        "LANGUAGE",
        "LC_ALL",
        "LC_MESSAGES",
        "LANG",
        "LC_CTYPE",
        "LC_TIME",
        "LC_NUMERIC",
        "LC_MONETARY",
        "LC_ADDRESS",
        "LC_TELEPHONE",
        "LC_MEASUREMENT",
        "LC_PAPER",
        "LC_NAME",
        "LC_COLLATE",
        "LC_IDENTIFICATION",
    ];
    let values = names.into_iter().filter_map(get);
    values
        .flat_map(|value| value.split(':').map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

#[cfg(target_os = "windows")]
fn system() -> Vec<String> {
    use windows_sys::Win32::Globalization::{
        GetUserDefaultLocaleName, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME,
    };
    let mut names = Vec::new();
    // LOCALE_NAME_MAX_LENGTH.
    let mut buffer = [0u16; 85];
    // SAFETY: the function writes at most as many units as the buffer has.
    let length = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    if length > 1 {
        names.push(String::from_utf16_lossy(&buffer[..length as usize - 1]));
    }
    let mut buffer = vec![0u16; 1024];
    let (mut count, mut length) = (0, buffer.len() as u32);
    // SAFETY: the numbers are valid for writes, and the buffer has `length` units.
    let done = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            buffer.as_mut_ptr(),
            &mut length,
        )
    };
    if done != 0 {
        // Each name ends with a zero, and so does the list.
        let used = &buffer[..(length as usize).min(buffer.len())];
        let list = used
            .split(|unit| *unit == 0)
            .filter(|name| !name.is_empty());
        names.extend(list.map(String::from_utf16_lossy));
    }
    names
}

#[cfg(target_os = "macos")]
fn system() -> Vec<String> {
    use objc2_core_foundation::{CFArray, CFLocale, CFString};
    let Some(names) = CFLocale::preferred_languages() else {
        return Vec::new();
    };
    // SAFETY: the array has the names of languages, which are strings.
    let names = unsafe { names.cast_unchecked::<CFString>() };
    let names: &CFArray<CFString> = names;
    names.iter().map(|name| name.to_string()).collect()
}

#[cfg(all(test, not(any(target_os = "windows", target_os = "macos"))))]
mod tests {
    use super::*;

    #[test]
    fn every_category_counts() {
        let locales = from_environment(|name| {
            let value = match name {
                "LANGUAGE" => "en_GB:en",
                "LANG" => "en_US.UTF-8",
                "LC_TIME" => "nl_NL.UTF-8",
                "LC_MEASUREMENT" => "C",
                _ => return None,
            };
            Some(value.into())
        });
        assert_eq!(locales, ["en_GB", "en", "en_US.UTF-8", "nl_NL.UTF-8", "C"]);
    }
}
