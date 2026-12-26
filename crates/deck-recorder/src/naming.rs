//! File and folder names.

use crate::error::RecorderError;
use crate::setup::RecorderMode;
use jiff::{Timestamp, tz::TimeZone};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since 1970.
pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

/// Formats a time in the local time zone, as `strftime` does.
pub fn local_time(unix_ms: u64, format: &str) -> String {
    let time = i64::try_from(unix_ms)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or_default();
    time.to_zoned_datetime(TimeZone::system())
        .strftime(format)
        .to_string()
}

/// `yyyy-mm-dd`.
pub(crate) fn date(unix_ms: u64) -> String {
    local_time(unix_ms, "%Y-%m-%d")
}

/// `hh-mm-ss`.
pub(crate) fn time_of_day(unix_ms: u64) -> String {
    local_time(unix_ms, "%H-%M-%S")
}

/// The longest name [`sanitize`] gives, in characters and in bytes. File systems allow 255 bytes,
/// and a prefix, an id of up to 64 characters and an extension have to fit as well.
const MAX_CHARS: usize = 64;
const MAX_BYTES: usize = 160;

/// Turns any text into a name that is a valid single file or folder name on every OS.
pub fn sanitize(name: &str) -> String {
    let mut bytes = 0;
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => ' ',
            c => c,
        })
        .take(MAX_CHARS)
        .take_while(|c| {
            bytes += c.len_utf8();
            bytes <= MAX_BYTES
        })
        .collect();
    // Windows drops trailing dots and spaces; a leading dot hides the folder elsewhere.
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        return "Unknown".to_owned();
    }
    let stem = trimmed.split('.').next().unwrap_or_default().trim_end();
    let numbered = |prefix: &str| {
        stem.get(..3)
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            && stem.len() == 4
            && stem.ends_with(|c: char| c.is_ascii_digit())
    };
    let reserved = ["con", "prn", "aux", "nul"]
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name));
    if reserved || numbered("com") || numbered("lpt") {
        return format!("_{trimmed}");
    }
    trimmed.to_owned()
}

/// Keeps what can be in an id.
fn sanitize_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

/// What the placeholders of a template stand for.
#[derive(Debug, Clone, Default)]
pub struct NameContext {
    /// When the recording started, or the replay was saved, in milliseconds since 1970.
    pub unix_ms: u64,
    /// `recording` or `replay`.
    pub kind: String,
    /// The name of the active scene. Empty in split mode, which has nothing of a scene.
    pub scene: String,
    /// A title given by the caller; may be empty.
    pub title: String,
}

impl NameContext {
    /// That of something made now in this mode, while this scene is active.
    pub fn of(mode: RecorderMode, kind: &str, scene: Option<&str>) -> Self {
        let scene = scene.filter(|_| mode == RecorderMode::Standard);
        Self {
            unix_ms: unix_ms(),
            kind: kind.to_owned(),
            scene: scene.unwrap_or_default().to_owned(),
            title: String::new(),
        }
    }
}

/// Fills in a template such as `{date} {time}` or `{scene}/{year}-{month}/{date} {time}` and returns
/// a relative path. `/` makes subfolders; nothing else in it or in a value can leave the folder.
///
/// Placeholders: `{date}`, `{time}`, `{year}`, `{month}`, `{day}`, `{hour}`, `{minute}`, `{second}`,
/// `{kind}`, `{scene}`, `{title}`. Unknown ones stay as they are.
pub fn expand_template(template: &str, context: &NameContext) -> PathBuf {
    let value = |name: &str| {
        Some(match name {
            "date" => date(context.unix_ms),
            "time" => time_of_day(context.unix_ms),
            "year" => local_time(context.unix_ms, "%Y"),
            "month" => local_time(context.unix_ms, "%m"),
            "day" => local_time(context.unix_ms, "%d"),
            "hour" => local_time(context.unix_ms, "%H"),
            "minute" => local_time(context.unix_ms, "%M"),
            "second" => local_time(context.unix_ms, "%S"),
            "kind" => context.kind.clone(),
            "scene" => context.scene.clone(),
            "title" => context.title.clone(),
            _ => return None,
        })
    };
    let fill = |part: &str| {
        let mut out = String::new();
        let mut rest = part;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            rest = &rest[open..];
            let known = rest
                .find('}')
                .and_then(|close| Some((value(&rest[1..close])?, close)));
            match known {
                Some((text, close)) => {
                    out.push_str(&text);
                    rest = &rest[close + 1..];
                }
                None => {
                    out.push('{');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        out
    };
    let parts: Vec<String> = template
        .split(['/', '\\'])
        .map(fill)
        .filter(|part| {
            !part
                .trim_matches(|c: char| c.is_whitespace() || c == '.')
                .is_empty()
        })
        .map(|part| sanitize(&part))
        .collect();
    if parts.is_empty() {
        let name = format!("{} {}", date(context.unix_ms), time_of_day(context.unix_ms));
        return PathBuf::from(name);
    }
    parts.iter().collect()
}

/// Creates `path`, or `path (2)` and so on if it exists, and returns the one made.
pub(crate) fn create_unique_dir(path: &Path) -> Result<PathBuf, RecorderError> {
    let failed = |path: &Path| RecorderError::io(format!("cannot create {}", path.display()));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(failed(parent))?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut candidate = path.to_owned();
    let mut n = 1u32;
    loop {
        n += 1;
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                candidate = path.with_file_name(format!("{name} ({n})"));
            }
            Err(error) => return Err(failed(&candidate)(error)),
        }
    }
}

/// The folder `<prefix><name> (<id>)` in `parent`. If one with this id has another name, because the
/// person or channel was renamed, it is renamed as well. The call recorder does the same.
pub(crate) fn ensure_id_folder(
    parent: &Path,
    prefix: &str,
    name: &str,
    id: &str,
) -> Result<PathBuf, RecorderError> {
    let suffix = format!(" ({})", sanitize_id(id));
    let wanted = parent.join(format!("{prefix}{}{suffix}", sanitize(name)));
    if wanted.is_dir() {
        return Ok(wanted);
    }
    let existing = fs::read_dir(parent).ok().and_then(|entries| {
        entries.flatten().find_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            (name.starts_with(prefix) && name.ends_with(&suffix) && path.is_dir()).then_some(path)
        })
    });
    if let Some(existing) = existing {
        return Ok(match fs::rename(&existing, &wanted) {
            Ok(()) => wanted,
            Err(_) => existing,
        });
    }
    fs::create_dir_all(&wanted).map_err(RecorderError::io(format!(
        "cannot create {}",
        wanted.display()
    )))?;
    Ok(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> NameContext {
        NameContext {
            unix_ms: 1_790_000_000_000,
            kind: "recording".into(),
            scene: "Game: 1/2".into(),
            title: String::new(),
        }
    }

    #[test]
    fn split_mode_has_no_scene() {
        let name = |mode| {
            let context = NameContext::of(mode, "recording", Some("Game"));
            expand_template("{scene}{kind}", &context)
        };
        assert_eq!(name(RecorderMode::Standard), Path::new("Gamerecording"));
        assert_eq!(name(RecorderMode::Split), Path::new("recording"));
    }

    #[test]
    fn templates() {
        let expand = |text: &str| {
            let path = expand_template(text, &context());
            path.to_string_lossy().replace('\\', "/")
        };
        let (day, time) = (date(1_790_000_000_000), time_of_day(1_790_000_000_000));
        assert_eq!(expand("{date} {time}"), format!("{day} {time}"));
        assert_eq!(expand("{year}-{month}-{day}"), day);
        assert_eq!(
            expand("{scene}/{kind} {nope}"),
            "Game_ 1_2/recording {nope}"
        );
        assert_eq!(expand("../../{kind}"), "recording");
        assert_eq!(expand("/etc/{title}/x"), "etc/x");
        assert_eq!(expand(" . "), format!("{day} {time}"));
        assert_eq!(expand("{{kind}"), "{recording");
    }

    #[test]
    fn names_are_valid_everywhere() {
        assert_eq!(sanitize("a/b\\c:d"), "a_b_c_d");
        assert_eq!(sanitize("..name. "), "name");
        assert_eq!(sanitize("CON"), "_CON");
        assert_eq!(sanitize("com1.txt"), "_com1.txt");
        assert_eq!(sanitize("console"), "console");
        assert_eq!(sanitize("\u{7}"), "Unknown");
        assert_eq!(sanitize("Лёха"), "Лёха");
        assert_eq!(sanitize(&"é".repeat(100)).chars().count(), 64);
        let emojis = "\u{1F3AE}".repeat(64);
        assert_eq!(sanitize(&emojis), "\u{1F3AE}".repeat(40));
    }

    #[test]
    fn the_longest_names_can_be_created() {
        let dir = tempfile::tempdir().unwrap();
        let (name, id) = ("\u{1F3AE}".repeat(64), "1".repeat(80));
        let folder = ensure_id_folder(dir.path(), "DM Group ", &name, &id).unwrap();
        assert!(folder.is_dir());
        let context = NameContext {
            title: name,
            ..context()
        };
        let path = dir.path().join(expand_template("{title}", &context));
        create_unique_dir(&path).unwrap();
        assert!(create_unique_dir(&path).unwrap().is_dir());
    }

    #[test]
    fn folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/rec");
        assert_eq!(create_unique_dir(&path).unwrap(), path);
        let second = create_unique_dir(&path).unwrap();
        assert!(second.ends_with("rec (2)"));

        let old = ensure_id_folder(dir.path(), "Server ", "Old", "12").unwrap();
        fs::write(old.join("x"), "").unwrap();
        let new = ensure_id_folder(dir.path(), "Server ", "New", "12").unwrap();
        assert!(new.ends_with("Server New (12)") && new.join("x").exists());
        assert!(!old.exists());
    }
}
