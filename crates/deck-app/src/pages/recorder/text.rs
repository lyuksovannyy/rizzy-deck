//! Names, numbers and times as the page shows them.

use deck_core::media::SourceKind;
use deck_recorder::{
    Backend, EncoderPreference, FrameReport, Scene, SceneItem, SourceSpec, TrackKind, local_time,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// "0:42", "1:02:03".
pub fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// "850 KB", "12.4 MB".
pub fn bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    let decimals = usize::from(unit >= 2 && value < 100.0);
    format!("{value:.decimals$} {}", UNITS[unit])
}

/// "1 track", "3 tracks".
pub fn count(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

/// A reason on a line of its own: "The window was closed.". Names of programs that are written small
/// stay as they are.
pub fn sentence(reason: &str) -> String {
    const SMALL: [&str; 2] = ["ffmpeg", "x264"];
    let reason = reason.trim().trim_end_matches('.');
    let first = reason.split(|c: char| !c.is_alphanumeric()).next();
    if first.is_some_and(|first| SMALL.contains(&first)) {
        return format!("{reason}.");
    }
    let mut letters = reason.chars();
    match letters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str()),
        None => String::new(),
    }
}

/// "3 frames lost".
pub fn frames_lost(lost: u64) -> String {
    let frames = count(lost.try_into().unwrap_or(usize::MAX), "frame");
    format!("{frames} lost")
}

/// The frame rate a file gets, with the one that was asked for if `is_whole`: "59.9 of 60 fps". `None`
/// for the first second.
pub fn measured(frames: &FrameReport, is_whole: bool) -> Option<String> {
    let round = |rate: f64| crate::ui::number((rate * 10.0).round() / 10.0);
    let rate = round(frames.measured?);
    Some(match is_whole {
        true => format!("{rate} of {} fps", round(frames.wanted)),
        false => format!("{rate} fps"),
    })
}

/// "97% unchanged", of the frames that were left out for that. `None` if there are none.
pub fn skipped(frames: &FrameReport) -> Option<String> {
    let percent = (frames.unchanged * 100).checked_div(frames.composed)?;
    (frames.unchanged > 0).then(|| format!("{percent}% unchanged"))
}

/// "24 Dec, 21:14" in the local time zone, with the year if it is not this one.
pub fn moment(unix_ms: u64, now: SystemTime) -> String {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let year = |ms| local_time(ms, "%Y");
    if year(unix_ms) == year(now.as_millis() as u64) {
        local_time(unix_ms, "%-d %b, %H:%M")
    } else {
        local_time(unix_ms, "%-d %b %Y, %H:%M")
    }
}

/// How long ago something was, for a list: "5 min ago", "3 h ago", "2 days ago", and the date from
/// a week on.
pub fn ago(created_unix_ms: u64, date: &str, now: SystemTime) -> String {
    let created = UNIX_EPOCH + Duration::from_millis(created_unix_ms);
    let age = now.duration_since(created).unwrap_or_default().as_secs();
    match age {
        0..60 => "Just now".into(),
        60..3600 => format!("{} min ago", age / 60),
        3600..86_400 => format!("{} h ago", age / 3600),
        86_400..604_800 => format!("{} ago", count((age / 86_400) as usize, "day")),
        _ => date.to_owned(),
    }
}

/// A volume in decibels; silence has none.
pub fn decibels(gain: f32) -> String {
    let db = to_db(gain);
    if db <= MIN_DB {
        "Off".into()
    } else {
        let db = (db * 10.0).round() / 10.0;
        let sign = if db > 0.0 { "+" } else { "" };
        format!("{sign}{} dB", crate::ui::number(f64::from(db)))
    }
}

/// The quietest position of a volume slider, which is silence.
pub const MIN_DB: f32 = -40.0;
/// The loudest.
pub const MAX_DB: f32 = 12.0;

pub fn to_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        MIN_DB
    } else {
        (20.0 * gain.log10()).clamp(MIN_DB, MAX_DB)
    }
}

pub fn from_db(db: f32) -> f32 {
    if db <= MIN_DB {
        0.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

/// The Lucide icon of a kind of source.
pub const fn kind_icon(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Display => "monitor",
        SourceKind::Window => "app-window",
        SourceKind::Camera | SourceKind::DiscordCamera => "webcam",
        SourceKind::Image => "image",
        SourceKind::Color => "palette",
        SourceKind::Text => "type",
        SourceKind::DiscordStream => "screen-share",
        SourceKind::Microphone | SourceKind::DiscordUserAudio => "mic",
        SourceKind::SystemAudio | SourceKind::AppAudio => "volume-2",
        SourceKind::Soundboard => "drum",
        SourceKind::Mix => "sliders-vertical",
    }
}

/// The icon of a scene's source.
pub const fn source_icon(source: &SourceSpec) -> &'static str {
    match source {
        SourceSpec::TestPattern { .. } => "tv-minimal",
        other => kind_icon(other.kind()),
    }
}

/// What a source is, in a word or two.
pub const fn source_kind(source: &SourceSpec) -> &'static str {
    match source {
        SourceSpec::Display { .. } => "Screen",
        SourceSpec::Window { .. } => "Window",
        SourceSpec::Camera { .. } => "Camera",
        SourceSpec::Image { .. } => "Image",
        SourceSpec::Color { .. } => "Color",
        SourceSpec::Text(_) => "Text",
        SourceSpec::TestPattern { .. } => "Test pattern",
        SourceSpec::DiscordCamera { .. } => "Camera of a call",
        SourceSpec::DiscordStream { .. } => "Stream of a call",
    }
}

/// The name of an item: its own, or what it shows.
pub fn item_name(item: &SceneItem) -> String {
    if !item.name.trim().is_empty() {
        return item.name.trim().to_owned();
    }
    match &item.source {
        SourceSpec::Window { title, .. } if !title.is_empty() => title.clone(),
        SourceSpec::Image { path } => path.file_name().map_or_else(
            || "Image".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        SourceSpec::Text(text) if !text.text.trim().is_empty() => {
            text.text.trim().lines().next().unwrap_or_default().into()
        }
        other => source_kind(other).to_owned(),
    }
}

/// `base`, or `base 2` and so on, whichever no name in `taken` is.
pub fn free_name<'a>(base: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let is_free = |name: &str| !taken.clone().any(|other| other.eq_ignore_ascii_case(name));
    if is_free(base) {
        return base.to_owned();
    }
    // There are fewer taken names than numbers.
    (2..)
        .map(|number| format!("{base} {number}"))
        .find(|name| is_free(name))
        .unwrap_or_default()
}

/// The name of a copy of a scene.
pub fn copy_name(scene: &Scene, scenes: &[Scene]) -> String {
    let base = format!("{} copy", scene.name);
    free_name(&base, scenes.iter().map(|scene| scene.name.as_str()))
}

/// The setting that asks for a back end.
pub const fn preference(backend: Backend) -> EncoderPreference {
    match backend {
        Backend::Nvenc => EncoderPreference::Nvenc,
        Backend::Vaapi => EncoderPreference::Vaapi,
        Backend::Qsv => EncoderPreference::Qsv,
        Backend::Amf => EncoderPreference::Amf,
        Backend::VideoToolbox => EncoderPreference::VideoToolbox,
        Backend::Software => EncoderPreference::Software,
    }
}

/// The name of a preference that is not available here.
pub const fn preference_name(preference: EncoderPreference) -> &'static str {
    match preference {
        EncoderPreference::Auto => "Automatic",
        EncoderPreference::Software => "Software",
        EncoderPreference::Nvenc => "NVENC",
        EncoderPreference::Vaapi => "VAAPI",
        EncoderPreference::Qsv => "Quick Sync",
        EncoderPreference::Amf => "AMF",
        EncoderPreference::VideoToolbox => "VideoToolbox",
    }
}

/// What a track of a recording holds.
pub const fn track_kind(kind: TrackKind) -> (&'static str, &'static str) {
    match kind {
        TrackKind::UserAudio => ("mic", "Voice"),
        TrackKind::LocalMic => ("mic", "Microphone"),
        TrackKind::StreamAudio => ("volume-2", "Sound"),
        TrackKind::StreamVideo => ("screen-share", "Video"),
        TrackKind::CameraVideo => ("webcam", "Camera"),
    }
}

/// The hash in the address of a Discord avatar, which is what a manifest stores.
pub fn avatar_hash(url: &str) -> Option<String> {
    let file = url.split_once("/avatars/")?.1.split('?').next()?;
    let hash = file.rsplit('/').next()?.split('.').next()?;
    (file.contains('/') && !hash.is_empty()).then(|| hash.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{Assets, icon_path};
    use deck_core::color::Rgb;
    use gpui_kit::AssetSource as _;

    #[test]
    fn times_and_sizes() {
        assert_eq!(clock(Duration::from_secs(42)), "0:42");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(850_400), "850 KB");
        assert_eq!(bytes(12_440_000), "12.4 MB");
        assert_eq!(bytes(250_000_000), "250 MB");
        assert_eq!(count(1, "track"), "1 track");
        assert_eq!(count(3, "track"), "3 tracks");
    }

    #[test]
    fn reasons_are_sentences() {
        assert_eq!(sentence("the window was closed"), "The window was closed.");
        assert_eq!(sentence("ffmpeg: no space."), "ffmpeg: no space.");
        assert_eq!(sentence(" "), "");
    }

    #[test]
    fn a_measured_rate_is_told_beside_the_wanted_one() {
        let mut frames = FrameReport {
            wanted: 60.0,
            ..FrameReport::default()
        };
        assert_eq!(measured(&frames, true), None);
        frames.measured = Some(59.94);
        assert_eq!(measured(&frames, true).unwrap(), "59.9 of 60 fps");
        assert_eq!(measured(&frames, false).unwrap(), "59.9 fps");
        assert_eq!(frames_lost(1), "1 frame lost");
        assert_eq!(frames_lost(12), "12 frames lost");
    }

    #[test]
    fn ages() {
        let now = UNIX_EPOCH + Duration::from_secs(2_000_000);
        let at = |age: u64| ago((2_000_000 - age) * 1000, "1970-01-01", now);
        assert_eq!(at(5), "Just now");
        assert_eq!(at(300), "5 min ago");
        assert_eq!(at(7200), "2 h ago");
        assert_eq!(at(90_000), "1 day ago");
        assert_eq!(at(900_000), "1970-01-01");
        // A clock that was set back.
        assert_eq!(ago(3_000_000_000, "x", now), "Just now");
    }

    #[test]
    fn moments_have_a_year_only_if_it_is_another_one() {
        let now = UNIX_EPOCH + Duration::from_secs(1_798_100_000);
        let near = moment(1_798_000_000_000, now);
        assert!(near.contains(" Dec, ") && !near.contains("2026"), "{near}");
        assert!(moment(1_700_000_000_000, now).contains(" Nov 2023, "));
    }

    #[test]
    fn volumes_survive_the_way_to_decibels_and_back() {
        for gain in [0.1, 0.5, 1.0, 2.0] {
            assert!((from_db(to_db(gain)) - gain).abs() < 1e-4);
        }
        assert_eq!(from_db(MIN_DB), 0.0);
        assert_eq!(decibels(0.0), "Off");
        assert_eq!(decibels(1.0), "0 dB");
        assert_eq!(decibels(2.0), "+6 dB");
    }

    #[test]
    fn names_are_unique() {
        let taken = ["Scene", "scene 2"];
        assert_eq!(free_name("Scene", taken.into_iter()), "Scene 3");
        assert_eq!(free_name("Camera", taken.into_iter()), "Camera");
    }

    #[test]
    fn an_item_without_a_name_is_called_after_its_source() {
        let mut item = SceneItem::new(
            SourceSpec::Image {
                path: "/a/logo.png".into(),
            },
            0.0,
            0.0,
            1.0,
            1.0,
        );
        assert_eq!(item_name(&item), "logo.png");
        item.source = SourceSpec::Color {
            color: Rgb::new(1, 2, 3),
        };
        assert_eq!(item_name(&item), "Color");
        item.name = "Backdrop".into();
        assert_eq!(item_name(&item), "Backdrop");
    }

    #[test]
    fn a_reason_is_a_sentence() {
        assert_eq!(sentence("the window was closed"), "The window was closed.");
        assert_eq!(sentence("NVENC is busy."), "NVENC is busy.");
        assert_eq!(sentence(" "), "");
    }

    #[test]
    fn hashes_of_avatars() {
        let url = deck_sunbird::avatar_url("80351110224678912", Some("abc123"));
        assert_eq!(avatar_hash(&url).as_deref(), Some("abc123"));
        let url = deck_sunbird::avatar_url("80351110224678912", None);
        assert_eq!(avatar_hash(&url), None);
        assert_eq!(avatar_hash(""), None);
    }

    /// Every icon the page names exists; a missing one would just not be there.
    #[test]
    fn the_icons_exist() {
        let sources = [
            include_str!("mod.rs"),
            include_str!("stage.rs"),
            include_str!("studio.rs"),
            include_str!("controls.rs"),
            include_str!("sources.rs"),
            include_str!("inspector.rs"),
            include_str!("audio.rs"),
            include_str!("output.rs"),
            include_str!("widgets.rs"),
            include_str!("add.rs"),
            include_str!("undo.rs"),
            include_str!("split.rs"),
            include_str!("thumbs.rs"),
        ];
        let mut names: Vec<&str> = [
            SourceKind::Display,
            SourceKind::Window,
            SourceKind::Camera,
            SourceKind::Image,
            SourceKind::Color,
            SourceKind::Text,
            SourceKind::DiscordStream,
            SourceKind::Microphone,
            SourceKind::AppAudio,
            SourceKind::Soundboard,
            SourceKind::Mix,
        ]
        .map(kind_icon)
        .into();
        names.extend(["bold", "italic", "highlighter", "text-wrap"]);
        names.extend(["tv-minimal", "mic", "volume-2", "screen-share", "webcam"]);
        for source in sources {
            for start in ["icon(\"", "EmptyState::new(\"", "Lead::Icon(\"", "icon: \""] {
                for part in source.split(start).skip(1) {
                    names.extend(part.split('"').next());
                }
            }
        }
        for name in names {
            assert!(Assets.load(&icon_path(name)).is_ok(), "{name}");
        }
    }
}
