//! What the dead keys of the systems put on the next letter.

/// The combining mark for an accent that stands alone, which is how Windows and macOS name a dead key.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(super) fn mark_of_accent(accent: char) -> Option<char> {
    Some(match accent {
        '`' => '\u{300}',
        // The dead keys of "US International" are the quotes.
        '´' | '\'' | '΄' => '\u{301}',
        '^' | 'ˆ' => '\u{302}',
        '~' | '˜' => '\u{303}',
        '¯' | 'ˉ' => '\u{304}',
        '˘' => '\u{306}',
        '˙' => '\u{307}',
        '¨' | '"' => '\u{308}',
        '°' | '˚' => '\u{30a}',
        '˝' => '\u{30b}',
        'ˇ' => '\u{30c}',
        '¸' | ',' => '\u{327}',
        '˛' => '\u{328}',
        'ͺ' => '\u{345}',
        // Some name the mark itself.
        '\u{300}'..='\u{36f}' => accent,
        _ => return None,
    })
}

/// The combining mark for a `dead_…` keysym of X11. `None` for other keysyms, and for the few that make
/// other letters, such as `dead_greek`.
#[cfg(target_os = "linux")]
pub(super) fn mark_of_keysym(keysym: u32) -> Option<char> {
    Some(match keysym {
        0xfe50 => '\u{300}',
        0xfe51 => '\u{301}',
        0xfe52 => '\u{302}',
        0xfe53 => '\u{303}',
        0xfe54 => '\u{304}',
        0xfe55 => '\u{306}',
        0xfe56 => '\u{307}',
        0xfe57 => '\u{308}',
        0xfe58 => '\u{30a}',
        0xfe59 => '\u{30b}',
        0xfe5a => '\u{30c}',
        0xfe5b => '\u{327}',
        0xfe5c => '\u{328}',
        0xfe5d => '\u{345}',
        0xfe5e => '\u{3099}',
        0xfe5f => '\u{309a}',
        0xfe60 => '\u{323}',
        0xfe61 => '\u{309}',
        0xfe62 => '\u{31b}',
        0xfe63 => '\u{335}',
        0xfe64 => '\u{313}',
        0xfe65 => '\u{314}',
        0xfe66 => '\u{30f}',
        0xfe67 => '\u{325}',
        0xfe68 => '\u{331}',
        0xfe69 => '\u{32d}',
        0xfe6a => '\u{330}',
        0xfe6b => '\u{32e}',
        0xfe6c => '\u{324}',
        0xfe6d => '\u{311}',
        0xfe6e => '\u{326}',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_become_marks() {
        assert_eq!(mark_of_accent('´'), Some('\u{301}'));
        assert_eq!(mark_of_accent('"'), Some('\u{308}'));
        assert_eq!(mark_of_accent('\u{323}'), Some('\u{323}'));
        assert_eq!(mark_of_accent('a'), None);
    }
}
