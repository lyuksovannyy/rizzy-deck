//! What a save writes: which files there will be, and the manifest that describes them.
//!
//! The new files have the names and ids of those they are made from, so that everything that is known about a
//! video or sound by its id, such as its place in the layout, holds for every version.

use super::edit::Edit;
use super::media::{Halt, Media, PictureInfo};
use super::take::{ALL_VOICES, PROGRAM, Part, Take, sound_id};
use super::write::{FileSettings, Foreign, KeptSound, Way, WriteAsk, extension_for};
use crate::error::RecorderError;
use crate::manifest::{
    Manifest, ManifestTrack, Mark, MarkEvent, Participant, ProgramFile, Span, TrackSource, chapters,
};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// One file of a plan.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Planned {
    /// How to write it.
    pub ask: WriteAsk,
    /// The video or sound it is of, and which of its files that are kept it is.
    pub id: String,
    pub place: usize,
    /// What that is called.
    pub label: String,
    /// The name it has in the old folder, and in the new one, with `/` between folders.
    pub old: String,
    pub new: String,
    /// When it takes over from the file before, on the new clock.
    pub from: Duration,
}

/// Everything a save writes.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Plan {
    pub files: Vec<Planned>,
    /// Files of the recording that nothing is left of, by their old names.
    pub gone: Vec<String>,
    /// The first file that could not be looked through to its end, though something of it is cut off or thought to
    /// be over before the start, and what was wrong with it.
    pub damage: Option<(PathBuf, String)>,
    /// What is kept of the take.
    pub range: Range<Duration>,
}

impl Plan {
    /// The files of the take with these changes. It looks into all of them, so it blocks. The take has to be
    /// [measured](Take::measure).
    pub fn new(
        take: &Take,
        edit: &Arc<Edit>,
        settings: &FileSettings,
        media: &dyn Media,
        halt: &Halt,
    ) -> Result<Self, RecorderError> {
        let range = edit.range(take.length);
        if range.is_empty() {
            return Err(RecorderError::NothingToSave);
        }
        let mut plan = Self {
            files: Vec::new(),
            gone: Vec::new(),
            damage: None,
            range,
        };
        let marks = kept_marks(&take.marks, &plan.millis());
        let length = plan.length_ms();
        for tile in &take.tiles {
            let kept = |stream: usize| {
                let id = sound_id(&tile.id, stream);
                (!edit.track(&id).is_left_out).then_some(KeptSound { stream, id })
            };
            let chapters = chapters(&marks, length).filter(|_| tile.id == PROGRAM);
            let ask = |part: &Part| -> Result<(WriteAsk, Option<String>), RecorderError> {
                let probe = media.probe(&part.file, halt)?;
                let own = part.picture.or(probe.picture);
                let sounds: Vec<_> = (0..probe.sounds).filter_map(kept).collect();
                let ask = WriteAsk {
                    file: part.file.clone(),
                    file_start: part.file_start,
                    file_end: probe.end,
                    // What the file says is what is decoded.
                    picture: probe.picture.map(|found| PictureInfo {
                        fps: own.and_then(|own| own.fps).or(found.fps),
                        ..found
                    }),
                    has_all_sounds: sounds.len() == probe.sounds,
                    sounds,
                    edit: edit.clone(),
                    video: tile.id.clone(),
                    length: take.length,
                    chapters: chapters.clone(),
                    settings: settings.clone(),
                    foreign: Foreign::default(),
                };
                Ok((ask, probe.damage))
            };
            plan.add(take, (&tile.id, &tile.label), &tile.parts, edit, ask)?;
        }
        // The others are in the files of their videos.
        for sound in take.sounds.iter().filter(|sound| sound.in_tile.is_none()) {
            let ask = |part: &Part| -> Result<(WriteAsk, Option<String>), RecorderError> {
                let probe = media.probe(&part.file, halt)?;
                let ask = WriteAsk {
                    file: part.file.clone(),
                    file_start: part.file_start,
                    file_end: probe.end,
                    picture: None,
                    sounds: vec![KeptSound {
                        stream: part.stream,
                        id: sound.id.clone(),
                    }],
                    has_all_sounds: probe.sounds == 1,
                    edit: edit.clone(),
                    video: String::new(),
                    length: take.length,
                    chapters: None,
                    settings: settings.clone(),
                    foreign: Foreign::default(),
                };
                Ok((ask, probe.damage))
            };
            plan.add(take, (&sound.id, &sound.label), &sound.parts, edit, ask)?;
        }
        if plan.files.is_empty() {
            return Err(RecorderError::NothingToSave);
        }
        Ok(plan)
    }

    fn add(
        &mut self,
        take: &Take,
        (id, label): (&str, &str),
        parts: &[Part],
        edit: &Edit,
        ask: impl Fn(&Part) -> Result<(WriteAsk, Option<String>), RecorderError>,
    ) -> Result<(), RecorderError> {
        let Range { start, end } = self.range;
        let mut place = 0;
        for (n, part) in parts.iter().enumerate() {
            let old = name_in(&take.folder, &part.file);
            // It is on from its turn until that of the next one.
            let until = parts.get(n + 1).map_or(Duration::MAX, |next| next.from);
            let is_on = part.from < end && until > start && part.from < until;
            if edit.track(id).is_left_out || !is_on {
                self.gone.push(old);
                continue;
            }
            let (ask, damage) = ask(part)?;
            let is_over = ask.file_start >= end || ask.file_end.is_some_and(|own| own <= start);
            if let Some(damage) = damage
                && (is_over || ask.way() != Way::Keep)
            {
                self.damage
                    .get_or_insert_with(|| (part.file.clone(), damage));
            }
            if is_over {
                self.gone.push(old);
                continue;
            }
            let extension = match ask.way() {
                // The same bytes.
                Way::Keep => None,
                _ => Some(extension_for(&part.file, ask.picture.is_some())),
            };
            let new = self.free_name(&old, extension);
            self.files.push(Planned {
                ask,
                id: id.to_owned(),
                place,
                label: label.to_owned(),
                old,
                new,
                from: part.from.saturating_sub(start),
            });
            place += 1;
        }
        Ok(())
    }

    /// The old name, with another extension if there has to be one.
    fn free_name(&self, old: &str, extension: Option<&str>) -> String {
        let Some(extension) = extension else {
            return old.to_owned();
        };
        let folder_end = old.rfind('/').map_or(0, |at| at + 1);
        let stem_end = old[folder_end..].rfind('.').filter(|at| *at > 0);
        let stem_end = stem_end.map_or(old.len(), |at| folder_end + at);
        if old[stem_end..].eq_ignore_ascii_case(&format!(".{extension}")) {
            return old.to_owned();
        }
        let stem = &old[..stem_end];
        let names = (1..).map(|n| match n {
            1 => format!("{stem}.{extension}"),
            n => format!("{stem} {n}.{extension}"),
        });
        let is_free = |name: &String| self.files.iter().all(|file| file.new != *name);
        // There are fewer files than numbers.
        { names }.find(is_free).unwrap_or_else(|| old.to_owned())
    }

    pub fn length_ms(&self) -> u64 {
        let Range { start, end } = self.millis();
        end - start
    }

    fn millis(&self) -> Range<u64> {
        let millis = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        millis(self.range.start)..millis(self.range.end)
    }

    /// About how many bytes it takes until the old files are given up.
    pub fn estimate(&self) -> u64 {
        let of = |file: &Planned| {
            let size = file.ask.file.metadata().map_or(0, |data| data.len());
            if !matches!(file.ask.way(), Way::Encode | Way::EncodeSounds) {
                return size;
            }
            let whole = file.ask.file_end.unwrap_or(file.ask.length).as_secs_f64();
            let part = (file.ask.new_length().as_secs_f64() / whole.max(0.001)).min(1.0);
            // The new encoder may be another one, and a still picture says little about the rest.
            (size as f64 * part * 1.5) as u64
        };
        self.files.iter().map(of).sum::<u64>() + (32 << 20)
    }

    /// How much work each file is, next to the others.
    pub fn weights(&self) -> Vec<f64> {
        let of = |file: &Planned| {
            let seconds = file.ask.new_length().as_secs_f64();
            let pixels = file.ask.picture.map_or(0.0, |picture| {
                f64::from(picture.width) * f64::from(picture.height)
            });
            match file.ask.way() {
                Way::Encode => seconds * (pixels / 1e6 + 0.02),
                Way::EncodeSounds => seconds * 0.03,
                Way::Keep | Way::Move => seconds * 0.01,
            }
        };
        self.files.iter().map(|file| of(file).max(0.001)).collect()
    }

    /// What the manifest of the recording is once these files are its files. The sizes of files are those of
    /// `size`, by new name.
    pub fn manifest(&self, old: &Manifest, size: impl Fn(&str) -> u64) -> Manifest {
        let range = self.millis();
        let marks = kept_marks(&old.marks, &range);
        let program = old.program.as_ref().and_then(|old| self.program(old));
        // The files of one video or sound in the order of their time, where the first of them was.
        let mut tracks: Vec<ManifestTrack> = Vec::new();
        let mut listed: Vec<&str> = Vec::new();
        for track in &old.tracks {
            let file = self.files.iter().find(|file| file.old == track.file);
            let Some(file) = file.filter(|file| !listed.contains(&file.id.as_str())) else {
                continue;
            };
            listed.push(&file.id);
            for file in self.files.iter().filter(|other| other.id == file.id) {
                let own = old.tracks.iter().find(|track| track.file == file.old);
                tracks.extend(own.map(|own| self.track(own, file, &size)));
            }
        }
        let everybody = self.files.iter().find(|file| file.id == ALL_VOICES);
        let everybody = everybody.or_else(|| {
            // It may be a track as well.
            let name = old.full_audio.as_ref()?;
            self.files.iter().find(|file| file.old == *name)
        });
        Manifest {
            kind: old.kind.clone(),
            call: old.call.clone(),
            date: old.date.clone(),
            created_unix_ms: old.created_unix_ms,
            duration_ms: range.end - range.start,
            full_audio: everybody.map(|file| file.new.clone()),
            tracks,
            marks,
            participants: old
                .participants
                .iter()
                .map(|who| kept_person(who, &range))
                .collect(),
            program,
            complete: true,
        }
    }

    fn program(&self, old: &ProgramFile) -> Option<ProgramFile> {
        let mut files = self.files.iter().filter(|file| file.id == PROGRAM);
        let first = files.next()?;
        let more: Vec<_> = files.collect();
        let size = first.ask.new_size();
        let names = old.audio_streams.iter().enumerate();
        let names = names.filter(|(n, _)| first.ask.sounds.iter().any(|sound| sound.stream == *n));
        Some(ProgramFile {
            file: first.new.clone(),
            audio_streams: names.map(|(_, name)| name.clone()).collect(),
            width: size.map_or(old.width, |size| size.width),
            height: size.map_or(old.height, |size| size.height),
            fps: old.fps,
            file_start_ms: millis(first.ask.new_start()),
            more_files: more.iter().map(|file| file.new.clone()).collect(),
            more_from_ms: more.iter().map(|file| millis(file.from)).collect(),
        })
    }

    fn track(
        &self,
        old: &ManifestTrack,
        file: &Planned,
        size: &impl Fn(&str) -> u64,
    ) -> ManifestTrack {
        let range = self.millis();
        let start = old.start_offset_ms.clamp(range.start, range.end);
        let end = old.start_offset_ms.saturating_add(old.duration_ms);
        let end = end.clamp(start, range.end);
        let new_size = file.ask.new_size();
        let source = match &old.source {
            // Whoever reads this expects a sound in the file otherwise.
            Some(TrackSource::Video { spec, .. }) if file.ask.sounds.is_empty() => {
                Some(TrackSource::Video {
                    spec: spec.clone(),
                    audio: Vec::new(),
                })
            }
            source => source.clone(),
        };
        ManifestTrack {
            // The first file gives a video its id, which has to stay also if that one is gone. The names of
            // the others say that they belong to it.
            id: match file.place {
                0 => file.id.clone(),
                n => format!("{}#{}", file.id, n + 1),
            },
            kind: old.kind,
            label: match file.place {
                0 if file.id != PROGRAM => file.label.clone(),
                _ => old.label.clone(),
            },
            user_id: old.user_id.clone(),
            file: file.new.clone(),
            start_offset_ms: start - range.start,
            file_start_ms: millis(file.ask.new_start()),
            duration_ms: end - start,
            bytes: size(&file.new),
            width: new_size.map(|size| size.width).or(old.width),
            height: new_size.map(|size| size.height).or(old.height),
            fps: old.fps,
            skips_unchanged: old.skips_unchanged && file.ask.way() != Way::Encode,
            marks: kept_marks(&old.marks, &range),
            source,
        }
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// A file as the manifest names it.
fn name_in(folder: &Path, file: &Path) -> String {
    let inner = file.strip_prefix(folder).unwrap_or(file);
    let parts = inner
        .components()
        .map(|part| part.as_os_str().to_string_lossy());
    parts.collect::<Vec<_>>().join("/")
}

/// The part of a stretch of time that is kept, on the new clock.
fn kept_span((start, end): (u64, u64), range: &Range<u64>) -> Option<(u64, u64)> {
    let (from, to) = (start.max(range.start), end.min(range.end));
    (from < to).then(|| (from - range.start, to - range.start))
}

/// The marks of what is kept, on the new clock. What began before goes on from its start.
fn kept_marks(marks: &[Mark], range: &Range<u64>) -> Vec<Mark> {
    let kept = |mark: &Mark| {
        let (start, end) = match mark.event {
            Some(MarkEvent::Start) => kept_span((mark.start_ms, mark.end_ms), range)?,
            Some(MarkEvent::Stop) if mark.start_ms == range.end => {
                (range.end - range.start, range.end - range.start)
            }
            _ => {
                let is_kept = range.contains(&mark.start_ms);
                is_kept
                    .then(|| mark.start_ms - range.start)
                    .map(|at| (at, at))?
            }
        };
        Some(Mark {
            start_ms: start,
            end_ms: end,
            ..mark.clone()
        })
    };
    marks.iter().filter_map(kept).collect()
}

fn kept_person(who: &Participant, range: &Range<u64>) -> Participant {
    let spans = who.present.iter();
    let spans = spans.filter_map(|span| kept_span((span.start_ms, span.end_ms), range));
    // The last change before the start still holds there.
    let before = who.states.iter().rfind(|state| state.at_ms <= range.start);
    let within =
        (who.states.iter()).filter(|state| state.at_ms > range.start && state.at_ms < range.end);
    let states = before.into_iter().chain(within).copied().map(|mut state| {
        state.at_ms = state.at_ms.saturating_sub(range.start);
        state
    });
    Participant {
        present: spans
            .map(|(start_ms, end_ms)| Span { start_ms, end_ms })
            .collect(),
        states: states.collect(),
        ..who.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{TrackKind, VoiceChange};
    use crate::scene::SourceSpec;
    use crate::settings::RecorderSettings;
    use crate::takes::fake::{FakeFile, FakeMedia};
    use std::fs;

    fn track(id: &str, kind: TrackKind, (start, length): (u64, u64)) -> ManifestTrack {
        ManifestTrack {
            id: id.into(),
            kind,
            label: format!("The {id}"),
            user_id: None,
            file: format!("{id}/file.{}", if kind.is_video() { "mkv" } else { "flac" }),
            start_offset_ms: start,
            file_start_ms: 0,
            duration_ms: length,
            bytes: 4,
            width: None,
            height: None,
            fps: None,
            skips_unchanged: false,
            marks: Vec::new(),
            source: None,
        }
    }

    fn manifest(tracks: Vec<ManifestTrack>) -> Manifest {
        let json = r#"{"kind": "recording", "call_type": "server", "date": "2026-12-26",
            "created_unix_ms": 7, "duration_ms": 10000, "full_audio": null, "tracks": []}"#;
        Manifest {
            tracks,
            ..serde_json::from_str(json).unwrap()
        }
    }

    struct Made {
        dir: tempfile::TempDir,
        media: FakeMedia,
        manifest: Manifest,
    }

    /// The files of this manifest, which are what their tracks say.
    fn made(manifest: Manifest, ends: &[(&str, u64)]) -> Made {
        let dir = tempfile::tempdir().unwrap();
        let media = FakeMedia::default();
        let add = |name: &str, file: FakeFile| {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "file").unwrap();
            media.add(path, file);
        };
        if let Some(program) = &manifest.program {
            for name in [&program.file].into_iter().chain(&program.more_files) {
                let sounds = program.audio_streams.len();
                add(
                    name,
                    FakeFile {
                        sounds,
                        ..FakeFile::video(1920, 1080)
                    },
                );
            }
        }
        for track in &manifest.tracks {
            let mut has_sound = matches!(&track.source, Some(TrackSource::Video { audio, .. }) if !audio.is_empty());
            // The program among the tracks.
            has_sound |= track.id.starts_with("program");
            let end = ends.iter().find(|(id, _)| *id == track.id);
            let kind = match track.kind.is_video() {
                true => FakeFile {
                    sounds: usize::from(has_sound),
                    ..FakeFile::video(1280, 720)
                },
                false => FakeFile::sound(),
            };
            let end = Duration::from_millis(end.map_or(10_000, |(_, end)| *end));
            let start = Duration::from_millis(track.file_start_ms);
            add(&track.file, FakeFile { end, start, ..kind });
        }
        Made {
            dir,
            media,
            manifest,
        }
    }

    impl Made {
        fn take(&self) -> Take {
            let mut take = Take::load(self.dir.path(), &self.manifest).unwrap();
            assert!(take.measure(&self.media, &Halt::default()).is_empty());
            take
        }

        fn plan(&self, edit: Edit) -> Result<Plan, RecorderError> {
            let settings = FileSettings::from(&RecorderSettings::default());
            Plan::new(
                &self.take(),
                &Arc::new(edit),
                &settings,
                &self.media,
                &Halt::default(),
            )
        }

        /// What a player finds in the folder with the new files.
        fn after(&self, plan: &Plan) -> Take {
            let manifest = plan.manifest(&self.manifest, |_| 9);
            let dir = tempfile::tempdir().unwrap();
            for file in &plan.files {
                let path = dir.path().join(&file.new);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "file").unwrap();
            }
            let take = Take::load(dir.path(), &manifest).unwrap();
            assert!(take.missing.is_empty());
            take
        }
    }

    fn streams(ask: &WriteAsk) -> Vec<usize> {
        ask.sounds.iter().map(|sound| sound.stream).collect()
    }

    fn trim(start_ms: u64, end_ms: u64) -> Edit {
        Edit {
            start_ms,
            end_ms: Some(end_ms),
            ..Edit::default()
        }
    }

    fn names(plan: &Plan) -> Vec<&str> {
        plan.files.iter().map(|file| file.new.as_str()).collect()
    }

    fn ids(take: &Take) -> Vec<&str> {
        let tiles = take.tiles.iter().map(|tile| tile.id.as_str());
        tiles
            .chain(take.sounds.iter().map(|sound| sound.id.as_str()))
            .collect()
    }

    #[test]
    fn a_split_recording_keeps_its_files_and_ids() {
        use TrackKind::{LocalMic, StreamAudio, StreamVideo};
        let mut screen = track("Screen", StreamVideo, (500, 9500));
        screen.source = Some(TrackSource::Video {
            spec: SourceSpec::Window {
                id: "w".into(),
                title: String::new(),
            },
            audio: vec!["a".into()],
        });
        let made = made(
            manifest(vec![
                screen,
                track("Screen 2", StreamVideo, (0, 10_000)),
                track("Microphone", LocalMic, (17, 9983)),
                track("Music", StreamAudio, (0, 1500)),
            ]),
            &[("Music", 1500)],
        );
        let plan = made.plan(trim(2000, 8000)).unwrap();
        let files = [
            "Screen/file.mkv",
            "Screen 2/file.mkv",
            "Microphone/file.flac",
        ];
        assert_eq!(names(&plan), files);
        // It was over before the start.
        assert_eq!(plan.gone, ["Music/file.flac"]);
        assert_eq!(
            streams(&plan.files[0].ask),
            [0],
            "the sound stays with its video"
        );
        assert!(plan.files.iter().all(|file| file.ask.way() == Way::Encode));

        let take = made.after(&plan);
        assert_eq!(ids(&take), ["Screen", "Screen 2", "Screen/0", "Microphone"]);
        assert_eq!(take.length, Duration::from_secs(6));
        let new = plan.manifest(&made.manifest, |_| 9);
        assert_eq!(
            (new.date.as_str(), new.created_unix_ms, new.complete),
            ("2026-12-26", 7, true)
        );
        let times = |track: &ManifestTrack| (track.start_offset_ms, track.duration_ms, track.bytes);
        assert!(new.tracks.iter().all(|track| times(track) == (0, 6000, 9)));
        assert_eq!(
            (new.tracks[0].width, new.tracks[0].height),
            (Some(1280), Some(720))
        );

        // Without a trim everything is as it was.
        let whole = made.plan(Edit::default()).unwrap();
        assert!(whole.files.iter().all(|file| file.ask.way() == Way::Keep));
        assert_eq!(whole.gone, [""; 0]);
        let all = whole.manifest(&made.manifest, |_| 4);
        let mut old = made.manifest.clone();
        for track in &mut old.tracks[..2] {
            (track.width, track.height) = (Some(1280), Some(720));
        }
        assert_eq!(all, old);
    }

    #[test]
    fn what_is_left_out_is_not_written() {
        use TrackKind::{StreamVideo, UserAudio};
        let mut old = manifest(vec![
            track("Screen", StreamVideo, (0, 10_000)),
            track("Ann", UserAudio, (0, 10_000)),
        ]);
        old.program = Some(ProgramFile {
            file: "program.mkv".into(),
            audio_streams: vec!["Mix".into(), "Game".into(), "Voice".into()],
            width: 1920,
            height: 1080,
            fps: None,
            file_start_ms: 0,
            more_files: Vec::new(),
            more_from_ms: Vec::new(),
        });
        let made = made(old, &[]);
        let mut edit = trim(0, 5000);
        for id in ["Screen", "program/1"] {
            edit.change_track(id, |track| track.is_left_out = true);
        }
        let plan = made.plan(edit.clone()).unwrap();
        assert_eq!(names(&plan), ["program.mkv", "Ann/file.flac"]);
        assert_eq!(plan.gone, ["Screen/file.mkv"]);
        assert_eq!(streams(&plan.files[0].ask), [0, 2]);
        let program = plan.manifest(&made.manifest, |_| 0).program.unwrap();
        assert_eq!(program.audio_streams, ["Mix", "Voice"]);

        for id in ["program", "Ann"] {
            edit.change_track(id, |track| track.is_left_out = true);
        }
        let error = made.plan(edit).unwrap_err();
        assert!(matches!(error, RecorderError::NothingToSave), "{error}");
        let error = made.plan(trim(10_000, 20_000)).unwrap_err();
        assert!(matches!(error, RecorderError::NothingToSave), "{error}");
    }

    #[test]
    fn a_video_of_several_files_stays_one() {
        use TrackKind::StreamVideo;
        let source = || Some(TrackSource::Audio { id: "s".into() });
        let of = |id: &str, times| ManifestTrack {
            source: source(),
            ..track(id, StreamVideo, times)
        };
        let made = made(
            manifest(vec![
                of("Game", (0, 3000)),
                // It grew, and its encoder failed.
                of("Game (3)", (3000, 3000)),
                of("Game (3)#2", (6000, 4000)),
            ]),
            &[("Game", 3000), ("Game (3)", 6000)],
        );
        for (start, end, files, starts) in [
            (1000, 9000, 3, vec![0, 2000, 5000]),
            (4000, 9000, 2, vec![0, 2000]),
            (7000, 9000, 1, vec![0]),
            (1000, 5000, 2, vec![0, 2000]),
        ] {
            let plan = made.plan(trim(start, end)).unwrap();
            assert_eq!((plan.files.len(), plan.gone.len()), (files, 3 - files));
            let take = made.after(&plan);
            assert_eq!(ids(&take), ["Game"], "from {start}");
            let found = take.tiles[0]
                .parts
                .iter()
                .map(|part| part.from.as_millis() as u64);
            assert_eq!(found.collect::<Vec<_>>(), starts, "from {start}");
        }
    }

    #[test]
    fn a_program_of_several_files_stays_one() {
        let listed = |id: &str, file: &str, times| ManifestTrack {
            file: file.into(),
            ..track(id, TrackKind::StreamVideo, times)
        };
        let mut old = manifest(vec![
            listed("program", "program.mkv", (0, 4000)),
            listed("program#2", "program_2.mkv", (4000, 6000)),
        ]);
        old.marks = vec![Mark::by_user(1000, "early"), Mark::by_user(6000, "here")];
        old.program = Some(ProgramFile {
            file: "program.mkv".into(),
            audio_streams: vec!["Mix".into()],
            width: 1920,
            height: 1080,
            fps: None,
            file_start_ms: 0,
            more_files: vec!["program_2.mkv".into()],
            more_from_ms: vec![4000],
        });
        let made = made(old, &[("program", 4000)]);
        let plan = made.plan(trim(3000, 9000)).unwrap();
        let take = made.after(&plan);
        assert_eq!(ids(&take), ["program", "program/0"]);
        let starts: Vec<_> = take.tiles[0]
            .parts
            .iter()
            .map(|part| part.from.as_millis())
            .collect();
        assert_eq!(starts, [0, 1000]);
        // The mark is a chapter at its new time.
        let chapters = plan.files[0].ask.chapters.as_ref().unwrap();
        assert!(chapters.contains("START=3000") && !chapters.contains("early"));

        let plan = made.plan(trim(5000, 9000)).unwrap();
        let new = plan.manifest(&made.manifest, |_| 0);
        assert_eq!(new.program.as_ref().unwrap().file, "program_2.mkv");
        assert_eq!(new.tracks[0].id, "program");
        assert_eq!(ids(&made.after(&plan)), ["program", "program/0"]);
    }

    #[test]
    fn a_video_that_came_later_still_does() {
        let mut late = track("Camera", TrackKind::CameraVideo, (4000, 3000));
        late.file_start_ms = 4000;
        let mic = track("Mic", TrackKind::LocalMic, (0, 10_000));
        let made = made(manifest(vec![late, mic]), &[("Camera", 7000)]);
        let plan = made.plan(trim(1000, 9000)).unwrap();
        assert_eq!(plan.files[0].ask.way(), Way::Move);
        let new = plan.manifest(&made.manifest, |_| 0);
        assert_eq!(
            (new.tracks[0].file_start_ms, new.tracks[0].start_offset_ms),
            (3000, 3000)
        );
        let plan = made.plan(trim(5000, 9000)).unwrap();
        assert_eq!(plan.files[0].ask.way(), Way::Encode);
        assert_eq!(
            plan.manifest(&made.manifest, |_| 0).tracks[0].file_start_ms,
            0
        );
        // It was not there yet.
        assert_eq!(names(&made.plan(trim(0, 4000)).unwrap()), ["Mic/file.flac"]);
    }

    #[test]
    fn names_change_only_where_the_format_cannot_be_written() {
        let of = |id: &str, file: &str| ManifestTrack {
            file: file.into(),
            ..track(id, TrackKind::StreamVideo, (0, 10_000))
        };
        let made = made(
            manifest(vec![of("a", "x.v1/a.mkv"), of("b", "x.v1/a.webm")]),
            &[],
        );
        assert_eq!(
            names(&made.plan(trim(0, 5000)).unwrap()),
            ["x.v1/a.mkv", "x.v1/a 2.mkv"]
        );
        assert_eq!(
            names(&made.plan(Edit::default()).unwrap()),
            ["x.v1/a.mkv", "x.v1/a.webm"]
        );
    }

    #[test]
    fn marks_and_people_move_with_the_start() {
        let mark = |event, start_ms, end_ms| Mark {
            event: Some(event),
            start_ms,
            end_ms,
            ..Mark::by_user(0, "x")
        };
        let marks = [
            mark(MarkEvent::Start, 500, 3000),
            mark(MarkEvent::Stop, 3000, 3000),
            mark(MarkEvent::Start, 200, 900),
            mark(MarkEvent::Stop, 900, 900),
            mark(MarkEvent::Start, 4000, 9000),
            mark(MarkEvent::Stop, 9000, 9000),
            Mark::by_user(1000, "first"),
            Mark::by_user(5000, "too late"),
        ];
        let found = kept_marks(&marks, &(1000..5000));
        let times: Vec<_> = found
            .iter()
            .map(|mark| (mark.start_ms, mark.end_ms))
            .collect();
        assert_eq!(times, [(0, 2000), (2000, 2000), (3000, 4000), (0, 0)]);

        let state = |at_ms, muted| VoiceChange {
            at_ms,
            muted,
            deafened: false,
        };
        let who = Participant {
            user_id: "1".into(),
            name: String::new(),
            avatar: None,
            is_self: false,
            present: vec![
                Span {
                    start_ms: 0,
                    end_ms: 900,
                },
                Span {
                    start_ms: 950,
                    end_ms: 2000,
                },
            ],
            states: vec![
                state(0, false),
                state(800, true),
                state(1500, false),
                state(6000, true),
            ],
        };
        let kept = kept_person(&who, &(1000..5000));
        assert_eq!(
            kept.present,
            [Span {
                start_ms: 0,
                end_ms: 1000
            }]
        );
        assert_eq!(kept.states, [state(0, true), state(500, false)]);
    }
}
