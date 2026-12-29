//! What to record besides the picture of the scene: sound, and single sources. Saved as JSON.

use crate::encoder::AudioFileFormat;
use crate::error::RecorderError;
use crate::manifest::{Person, TrackKind, TrackSource};
use crate::naming::sanitize;
use crate::pacing::FrameRate;
use crate::scene::SourceSpec;
use crate::session::{PROGRAM_STEM, VOICES_STEM};
use deck_core::media::{SourceId, SourceKind};
use deck_core::renamed::current_title;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const fn yes() -> bool {
    true
}

const fn one() -> f32 {
    1.0
}

/// A source of sound for the program.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTrackSpec {
    /// The source.
    pub source_id: SourceId,
    /// The name of its audio stream.
    pub name: String,
    /// The volume as a factor: 1 leaves it as it is.
    #[serde(default = "one")]
    pub gain: f32,
    /// Part of the mix that is heard with the program.
    #[serde(default = "yes")]
    pub in_program: bool,
    /// Also an audio stream of its own in the program recording, with the same gain.
    #[serde(default)]
    pub record_separately: bool,
}

impl AudioTrackSpec {
    /// A track that is part of the program.
    pub fn new(source_id: impl Into<SourceId>, name: impl Into<String>) -> Self {
        Self {
            source_id: source_id.into(),
            name: name.into(),
            gain: 1.0,
            in_program: true,
            record_separately: false,
        }
    }

    /// Whether it is the sound of somebody in a call.
    pub fn is_of_call(&self) -> bool {
        is_of_call(&self.source_id)
    }
}

/// Whether this is the voice or the sound of the stream of somebody in a call.
fn is_of_call(id: &SourceId) -> bool {
    id.as_str().starts_with("discord:")
}

/// What to record into a file of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IsoMedia {
    /// A picture in its native size, with its sound in the same file.
    Video {
        /// The picture.
        source: SourceSpec,
        /// The sound that belongs to it, mixed into one audio stream; may be empty.
        #[serde(default)]
        audio: Vec<SourceId>,
        /// The frame rate; that of the settings if absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fps: Option<FrameRate>,
    },
    /// Sound.
    Audio {
        /// The source.
        source: SourceId,
        /// What it is. Voices also go into `all audio`.
        kind: SourceKind,
    },
}

/// A source that is recorded into a file of its own ("ISO recording").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsoSource {
    /// Its name, used for the folder if it has no owner.
    pub name: String,
    /// What is recorded.
    #[serde(flatten)]
    pub media: IsoMedia,
    /// Whose it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Person>,
    /// Whether [`RecordingSetup::skip_unchanged`] has it, for whoever records it.
    #[serde(skip)]
    pub(crate) skips_unchanged: bool,
}

impl IsoSource {
    /// A picture without sound.
    pub fn video(name: impl Into<String>, source: SourceSpec) -> Self {
        Self {
            name: name.into(),
            media: IsoMedia::Video {
                source,
                audio: Vec::new(),
                fps: None,
            },
            owner: None,
            skips_unchanged: false,
        }
    }

    /// Sound.
    pub fn audio(name: impl Into<String>, source: impl Into<SourceId>, kind: SourceKind) -> Self {
        Self {
            name: name.into(),
            media: IsoMedia::Audio {
                source: source.into(),
                kind,
            },
            owner: None,
            skips_unchanged: false,
        }
    }

    /// Adds sound to a picture. Does nothing for a source that is sound itself.
    #[must_use]
    pub fn with_audio(mut self, id: impl Into<SourceId>) -> Self {
        if let IsoMedia::Video { audio, .. } = &mut self.media {
            audio.push(id.into());
        }
        self
    }

    /// Sets whose it is.
    #[must_use]
    pub fn owned_by(mut self, owner: Person) -> Self {
        self.owner = Some(owner);
        self
    }

    /// What it is opened by; `None` for a picture that is described instead, such as a color.
    pub fn id(&self) -> Option<&SourceId> {
        match &self.media {
            IsoMedia::Video {
                source:
                    SourceSpec::Display { id }
                    | SourceSpec::Window { id, .. }
                    | SourceSpec::Camera { id },
                ..
            } => Some(id),
            IsoMedia::Video { .. } => None,
            IsoMedia::Audio { source, .. } => Some(source),
        }
    }

    /// Whether both record the same thing, whatever they are called.
    pub fn same_media(&self, other: &Self) -> bool {
        match (&self.media, &other.media) {
            (
                IsoMedia::Video { source, audio, .. },
                IsoMedia::Video {
                    source: other_source,
                    audio: other_audio,
                    ..
                },
            ) => source.is_same(other_source) && audio == other_audio,
            (a, b) => a == b,
        }
    }

    /// Whether both give the same file.
    pub(crate) fn same_file(&self, other: &Self) -> bool {
        let owner = |source: &Self| source.owner.as_ref().map(|owner| owner.user_id.clone());
        self.media == other.media
            && self.skips_unchanged == other.skips_unchanged
            && self.name == other.name
            && self.label() == other.label()
            && owner(self) == owner(other)
    }

    /// Whether it is a voice, camera or stream of somebody in a call.
    pub fn is_of_call(&self) -> bool {
        match &self.media {
            IsoMedia::Video { source, .. } => source.user_id().is_some(),
            IsoMedia::Audio { source, kind } => {
                *kind == SourceKind::DiscordUserAudio || is_of_call(source)
            }
        }
    }

    /// Where its file is in the folder of a recording, unless that name is taken there. The format is that
    /// of files with sound alone.
    pub fn file_path(&self, sounds: AudioFileFormat) -> PathBuf {
        let extension = match &self.media {
            IsoMedia::Video { .. } => "mkv",
            IsoMedia::Audio { .. } => sounds.extension(),
        };
        let name = format!("{}.{extension}", self.kind().file_stem());
        Path::new(&self.folder_name()).join(name)
    }

    /// The name of its folder if it has no owner: its own, unless a file of the recording has that.
    pub(crate) fn folder_name(&self) -> String {
        let name = sanitize(&self.name);
        let is_file = |stem: &str| {
            let end = name.get(stem.len()..).filter(|end| end.starts_with('.'));
            let start = name.get(..stem.len());
            end.is_some() && start.is_some_and(|start| start.eq_ignore_ascii_case(stem))
        };
        match ["manifest", PROGRAM_STEM, VOICES_STEM]
            .into_iter()
            .any(is_file)
        {
            true => format!("{name}_"),
            false => name,
        }
    }

    /// What its file will be.
    pub fn kind(&self) -> TrackKind {
        match &self.media {
            IsoMedia::Video { source, .. } => TrackKind::of(source.kind()),
            IsoMedia::Audio { kind, .. } => TrackKind::of(*kind),
        }
    }

    pub(crate) fn origin(&self) -> TrackSource {
        match self.media.clone() {
            IsoMedia::Video { source, audio, .. } => TrackSource::Video {
                spec: source,
                audio,
            },
            IsoMedia::Audio { source, .. } => TrackSource::Audio { id: source },
        }
    }

    /// The name to show: that of the owner, or its own.
    pub(crate) fn label(&self) -> String {
        match &self.owner {
            Some(owner) if !owner.name.trim().is_empty() => owner.name.clone(),
            _ => self.name.clone(),
        }
    }
}

/// What of everybody in a call gets files of its own without being selected, also of people who come
/// later. On by default; what is recorded at all is up to
/// [`RecorderSettings::record_sources`](crate::RecorderSettings::record_sources).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRule {
    /// Their voices, and the microphone of the user of this computer.
    #[serde(default)]
    pub voices: bool,
    /// Their streams.
    #[serde(default)]
    pub streams: bool,
    /// Their cameras.
    #[serde(default)]
    pub cameras: bool,
}

impl Default for CallRule {
    fn default() -> Self {
        Self {
            voices: true,
            streams: true,
            cameras: true,
        }
    }
}

impl CallRule {
    /// Nobody is recorded without being selected.
    pub const NOBODY: Self = Self {
        voices: false,
        streams: false,
        cameras: false,
    };

    /// Whether it adds anything.
    pub const fn is_any(&self) -> bool {
        self.voices || self.streams || self.cameras
    }

    /// Whether it adds this source of somebody in the call.
    pub fn covers(&self, source: &IsoSource) -> bool {
        match source.kind() {
            TrackKind::UserAudio | TrackKind::LocalMic => self.voices,
            TrackKind::StreamVideo | TrackKind::StreamAudio => self.streams,
            TrackKind::CameraVideo => self.cameras,
        }
    }
}

/// How a recording is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecorderMode {
    /// The scenes as one video, and files for single sources beside it if the settings say so.
    #[default]
    Standard,
    /// No scenes: every screen, window, camera and source of sound in [`SplitSetup::sources`] gets a
    /// file of its own.
    Split,
}

/// What split mode records without being chosen one by one, also of what appears later. The application
/// looks what there is, and gives it to
/// [`RecorderHandle::set_matched`](crate::RecorderHandle::set_matched).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitRules {
    /// Every screen.
    pub screens: bool,
    /// Every window of these applications.
    pub windows_of: Vec<String>,
    /// Every application that plays something.
    pub apps: bool,
}

impl SplitRules {
    /// Whether they add anything.
    pub const fn is_any(&self) -> bool {
        self.screens || self.apps || !self.windows_of.is_empty()
    }
}

/// What split mode records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitSetup {
    /// The sources, each with a file of its own.
    pub sources: Vec<IsoSource>,
    /// Those of [`Self::sources`] that are not recorded now, by their [`IsoSource::id`]. They stay in the
    /// list as they could not be found again: what the user picked in a dialog of the desktop is in no
    /// other list.
    pub off: Vec<SourceId>,
    /// The frame rate of every video that has none of its own.
    pub fps: FrameRate,
    /// What is recorded besides the sources.
    pub rules: SplitRules,
}

impl Default for SplitSetup {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            off: Vec::new(),
            fps: FrameRate::FPS_60,
            rules: SplitRules::default(),
        }
    }
}

impl SplitSetup {
    /// Whether this source stays in the list without being recorded.
    pub fn is_off(&self, source: &IsoSource) -> bool {
        source.id().is_some_and(|id| self.off.contains(id))
    }

    /// The sources that are recorded.
    pub fn recorded(&self) -> impl Iterator<Item = &IsoSource> {
        self.sources.iter().filter(|source| !self.is_off(source))
    }
}

/// The sound and the single sources to record.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSetup {
    /// The sound of the program.
    pub audio: Vec<AudioTrackSpec>,
    /// Sources with a file of their own.
    pub sources: Vec<IsoSource>,
    /// Who else in a call gets one.
    pub call: CallRule,
    /// Whether scenes are recorded or every source by itself.
    pub mode: RecorderMode,
    /// What split mode records. It is kept while the other mode is on.
    pub split: SplitSetup,
    /// The sources in whose files a frame that is the same as the one before is left out, in both modes and
    /// whatever chose them. An experiment. The files have an uneven frame rate then, which not every program
    /// handles. It counts for what is started afterwards, and never for the scenes. Change it with
    /// [`Self::set_skips_unchanged`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skip_unchanged: Vec<SourceSpec>,
}

impl RecordingSetup {
    /// Whether frames that are the same as the one before are left out of the file of this source.
    pub fn skips_unchanged(&self, source: &SourceSpec) -> bool {
        source.can_stand_still()
            && self
                .skip_unchanged
                .iter()
                .any(|other| other.is_same(source))
    }

    /// Sets that. Does nothing for a source that never [stands still](SourceSpec::can_stand_still).
    pub fn set_skips_unchanged(&mut self, source: &SourceSpec, on: bool) {
        self.skip_unchanged.retain(|other| !other.is_same(source));
        if on && source.can_stand_still() {
            self.skip_unchanged.push(source.clone());
        }
    }

    /// Tells the sources whether that is so for them.
    pub(crate) fn mark_skipping(&self, sources: &mut [IsoSource]) {
        for source in sources {
            source.skips_unchanged = match &source.media {
                IsoMedia::Video { source, .. } => self.skips_unchanged(source),
                IsoMedia::Audio { .. } => false,
            };
        }
    }

    /// Loads it, or gives an empty one if there is no file yet.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        /// Of files from before there was a rule.
        #[derive(Deserialize)]
        struct Saved {
            #[serde(flatten)]
            setup: RecordingSetup,
            #[serde(default)]
            call: Option<CallRule>,
        }
        let Saved { mut setup, call } = match deck_core::fs::load_json(path) {
            Err(error) if error.is_not_found() => return Ok(Self::default()),
            loaded => loaded?,
        };
        // Whoever selected single people wants only these.
        let has_people = setup.sources.iter().any(|source| source.owner.is_some());
        setup.call = call.unwrap_or(match has_people {
            true => CallRule::NOBODY,
            false => CallRule::default(),
        });
        // The channels of the mixer that had another name when they were picked.
        let tracks = setup.audio.iter_mut().map(|track| &mut track.name);
        let sources = setup.sources.iter_mut().map(|source| &mut source.name);
        for name in tracks.chain(sources) {
            *name = current_title(name).to_owned();
        }
        Ok(setup)
    }

    /// What gets a file of its own in this mode: the selected sources, and in standard mode those of
    /// the people in the call that the rule adds.
    pub(crate) fn sources_in(&self, mode: RecorderMode, people: &[IsoSource]) -> Vec<IsoSource> {
        if mode == RecorderMode::Split {
            return self.split.recorded().cloned().collect();
        }
        let mut all = self.sources.clone();
        for source in people.iter().filter(|source| self.call.covers(source)) {
            if !all.iter().any(|other| other.same_media(source)) {
                all.push(source.clone());
            }
        }
        all
    }

    /// Whether a recording in this mode may get sources later that nobody selected.
    pub(crate) fn expects_people(&self, mode: RecorderMode) -> bool {
        match mode {
            RecorderMode::Standard => self.call.is_any(),
            RecorderMode::Split => self.split.rules.is_any(),
        }
    }

    /// Saves it. A crash leaves the old file or the new one.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), RecorderError> {
        Ok(deck_core::fs::save_json(path, self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_with_the_old_name_of_the_soundboard_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.json");
        std::fs::write(
            &path,
            r#"{
                "audio": [{ "source_id": "mixer:channel:3", "name": "Soundpad (Stream)" }],
                "sources": [{ "name": "Horns", "type": "audio", "source": "mixer:channel:2",
                              "kind": "soundpad" }]
            }"#,
        )
        .unwrap();
        let setup = RecordingSetup::load(&path).unwrap();
        assert_eq!(setup.audio[0].name, "Soundboard (Microphone)");
        let horns = IsoSource::audio("Horns", "mixer:channel:2", SourceKind::Soundboard);
        assert_eq!(setup.sources, [horns]);
        setup.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.to_lowercase().contains("soundpad"), "{text}");
    }

    #[test]
    fn knows_what_belongs_to_a_call() {
        let camera = SourceSpec::DiscordCamera {
            user_id: "7".into(),
        };
        let screen = SourceSpec::Display { id: "a".into() };
        assert!(IsoSource::video("Ann", camera).is_of_call());
        assert!(
            IsoSource::audio("Ann", "discord:7:voice", SourceKind::DiscordUserAudio).is_of_call()
        );
        assert!(IsoSource::audio("Ann", "discord:7:stream", SourceKind::AppAudio).is_of_call());
        assert!(!IsoSource::video("Left", screen).is_of_call());
        assert!(!IsoSource::audio("Me", "mic", SourceKind::Microphone).is_of_call());
    }

    #[test]
    fn a_window_stays_the_same_with_another_title() {
        let window = |id: &str, title: &str| {
            let (id, title) = (id.into(), title.into());
            IsoSource::video("Window", SourceSpec::Window { id, title })
        };
        assert!(window("7", "Inbox").same_media(&window("7", "Inbox (1)")));
        assert!(!window("7", "Inbox").same_media(&window("8", "Inbox")));
        let sound = IsoSource::audio("Fire: fox", "a", SourceKind::AppAudio);
        let path = sound.file_path(AudioFileFormat::Flac);
        assert_eq!(path, Path::new("Fire_ fox/stream audio.flac"));
        let path = window("7", "Inbox").file_path(AudioFileFormat::Flac);
        assert_eq!(path, Path::new("Window/stream.mkv"));
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.json");
        assert_eq!(
            RecordingSetup::load(&path).unwrap(),
            RecordingSetup::default()
        );
        let stream = SourceSpec::DiscordStream {
            user_id: "7".into(),
        };
        let setup = RecordingSetup {
            audio: vec![AudioTrackSpec::new("mic", "Microphone")],
            sources: vec![
                IsoSource::video("Stream", stream)
                    .with_audio("discord:7:stream")
                    .owned_by(Person {
                        user_id: "7".into(),
                        name: "Ann".into(),
                        ..Person::default()
                    }),
                IsoSource::audio("Me", "mic", SourceKind::Microphone),
            ],
            call: CallRule {
                voices: true,
                ..CallRule::NOBODY
            },
            mode: RecorderMode::Split,
            split: SplitSetup {
                sources: vec![IsoSource::video(
                    "Left",
                    SourceSpec::Display { id: "a".into() },
                )],
                fps: FrameRate::whole(120),
                rules: SplitRules {
                    windows_of: vec!["Firefox".into()],
                    ..SplitRules::default()
                },
                off: vec!["display:a".into()],
            },
            skip_unchanged: vec![SourceSpec::Display { id: "a".into() }],
        };
        setup.save(&path).unwrap();
        assert_eq!(RecordingSetup::load(&path).unwrap(), setup);
        assert_eq!(setup.sources[0].label(), "Ann");
        assert_eq!(setup.sources[0].kind(), TrackKind::StreamVideo);
        assert_eq!(setup.sources[1].kind(), TrackKind::LocalMic);

        let stream = &setup.sources[0];
        let mut other = stream.clone();
        other.name = "Screen".into();
        assert!(other.same_media(stream) && !other.same_file(stream));
        other = stream.clone();
        if let IsoMedia::Video { fps, .. } = &mut other.media {
            *fps = Some(FrameRate::FPS_30);
        }
        assert!(other.same_media(stream) && !other.same_file(stream));
        other = stream.clone();
        if let Some(owner) = &mut other.owner {
            owner.avatar = Some("new".into());
        }
        assert!(other.same_file(stream));
        assert!(!other.with_audio("more").same_media(stream));
        assert!(!setup.sources[1].same_media(stream));
    }

    fn of(name: &str) -> [IsoSource; 3] {
        let owner = Person {
            user_id: name.into(),
            name: name.into(),
            ..Person::default()
        };
        let user_id = || name.to_owned();
        let voice = format!("discord:{name}:voice");
        [
            IsoSource::audio("Voice", voice, SourceKind::DiscordUserAudio),
            IsoSource::video("Stream", SourceSpec::DiscordStream { user_id: user_id() }),
            IsoSource::video("Camera", SourceSpec::DiscordCamera { user_id: user_id() }),
        ]
        .map(|source| source.owned_by(owner.clone()))
    }

    #[test]
    fn a_rule_adds_everybody_in_the_call() {
        let people = [of("ann"), of("ben")].concat();
        let mut setup = RecordingSetup::default();
        assert_eq!(setup.sources_in(RecorderMode::Standard, &people), people);
        assert!(setup.sources_in(RecorderMode::Standard, &[]).is_empty());
        // Whoever is selected as well has one file, and keeps it when the rule is off.
        setup.sources = vec![people[1].clone()];
        assert_eq!(setup.sources_in(RecorderMode::Standard, &people).len(), 6);
        setup.call = CallRule {
            cameras: true,
            ..CallRule::NOBODY
        };
        let names = |sources: Vec<IsoSource>| {
            let names = sources.into_iter().map(|s| (s.label(), s.name));
            names.collect::<Vec<_>>()
        };
        let own = |who: &str, what: &str| (who.to_owned(), what.to_owned());
        let wanted = [
            own("ann", "Stream"),
            own("ann", "Camera"),
            own("ben", "Camera"),
        ];
        assert_eq!(
            names(setup.sources_in(RecorderMode::Standard, &people)),
            wanted
        );
    }

    #[test]
    fn no_source_takes_the_place_of_a_file_of_the_recording() {
        let folder = |name: &str| {
            let source = IsoSource::video(name, SourceSpec::Display { id: "a".into() });
            let path = source.file_path(AudioFileFormat::Flac);
            path.parent().unwrap().to_str().unwrap().to_owned()
        };
        assert_eq!(folder("manifest.json"), "manifest.json_");
        assert_eq!(folder("Manifest.JSON"), "Manifest.JSON_");
        assert_eq!(folder("program.mkv"), "program.mkv_");
        assert_eq!(folder("all audio.flac"), "all audio.flac_");
        // Folders without a dot are no files.
        for fine in ["manifest", "Program", "all audio", "ä", "my manifest.json"] {
            assert_eq!(folder(fine), fine);
        }
    }

    #[test]
    fn split_mode_has_a_selection_of_its_own() {
        let screen = IsoSource::video("Screen", SourceSpec::Display { id: "a".into() });
        let mut setup = RecordingSetup {
            sources: of("ann").to_vec(),
            ..RecordingSetup::default()
        };
        setup.split.sources = vec![screen.clone()];
        let split = setup.sources_in(RecorderMode::Split, &of("ben"));
        assert_eq!(split, [screen]);
        assert!(!setup.expects_people(RecorderMode::Split));
        // Kept in the list, but not recorded for now.
        setup.split.off = vec!["a".into()];
        assert_eq!(setup.sources_in(RecorderMode::Split, &[]), []);
        setup.split.off = vec!["b".into()];
        assert_eq!(setup.sources_in(RecorderMode::Split, &[]).len(), 1);
        setup.split.rules.apps = true;
        assert!(setup.expects_people(RecorderMode::Split));
        assert_eq!(setup.sources_in(RecorderMode::Standard, &[]), of("ann"));
        // A file from before there were modes.
        let old = serde_json::json!({ "audio": [], "sources": [], "call": CallRule::NOBODY });
        let old: RecordingSetup = serde_json::from_value(old).unwrap();
        assert_eq!(old.mode, RecorderMode::Standard);
        assert_eq!(old.split, SplitSetup::default());
    }

    #[test]
    fn unchanged_frames_are_skipped_for_the_chosen_sources_only() {
        // A file from before there was that switch, and what is written without it.
        let old = serde_json::json!({ "audio": [], "sources": [] });
        let old: RecordingSetup = serde_json::from_value(old).unwrap();
        assert!(old.skip_unchanged.is_empty());
        let json = serde_json::to_string(&old).unwrap();
        assert!(!json.contains("skip"), "{json}");

        let window = |title: &str| SourceSpec::Window {
            id: "w".into(),
            title: title.into(),
        };
        let screen = SourceSpec::Display { id: "a".into() };
        let camera = SourceSpec::Camera { id: "c".into() };
        let mut setup = RecordingSetup::default();
        setup.split.sources = vec![
            IsoSource::video("Clock", screen.clone()),
            IsoSource::video("Window", window("Now")),
            IsoSource::video("Me", camera.clone()),
            IsoSource::audio("Microphone", "mic", SourceKind::Microphone),
        ];
        setup.set_skips_unchanged(&screen, true);
        setup.set_skips_unchanged(&screen, true);
        setup.set_skips_unchanged(&window("Then"), true);
        setup.set_skips_unchanged(&camera, true);
        assert_eq!(
            setup.skip_unchanged.len(),
            2,
            "never a camera, and none twice"
        );
        let marked = |setup: &RecordingSetup| {
            let mut sources = setup.sources_in(RecorderMode::Split, &[]);
            setup.mark_skipping(&mut sources);
            let marks = sources.iter().map(|source| source.skips_unchanged);
            (marks.collect::<Vec<_>>(), sources)
        };
        let (marks, before) = marked(&setup);
        assert_eq!(marks, [true, true, false, false]);
        setup.set_skips_unchanged(&screen, false);
        let (marks, after) = marked(&setup);
        assert_eq!(marks, [false, true, false, false]);
        // A replay buffer begins this one anew, and a recording goes on with it as it is.
        assert!(!after[0].same_file(&before[0]) && after[0].same_media(&before[0]));
        assert!(after[1].same_file(&before[1]));
    }

    #[test]
    fn an_old_setup_with_selected_people_records_only_these() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.json");
        let load = |sources: &[IsoSource]| {
            let json = serde_json::json!({ "audio": [], "sources": sources });
            std::fs::write(&path, json.to_string()).unwrap();
            RecordingSetup::load(&path).unwrap()
        };
        assert_eq!(load(&of("ann")).call, CallRule::NOBODY);
        assert_eq!(load(&[]).call, CallRule::default());
        let screen = IsoSource::video("Screen", SourceSpec::Display { id: "a".into() });
        assert!(load(&[screen]).call.is_any());
    }
}
