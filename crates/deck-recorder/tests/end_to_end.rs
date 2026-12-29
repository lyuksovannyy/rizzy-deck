//! Records from test sources with the ffmpeg of this computer and checks the files with ffprobe.
//!
//! `cargo test -p deck-recorder --test end_to_end -- --ignored`

use deck_core::media::{
    AudioChunk, AudioFormat, MediaClock, PixelFormat, SourceId, SourceKind, VideoFrame,
    audio_channel, video_channel,
};
use deck_core::paths::Paths;
use deck_recorder::takes::Take;
use deck_recorder::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::sleep;
use std::time::{Duration, Instant};

const FPS: f64 = 30.0;
const FRAME: f64 = 1.0 / FPS;

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// A camera and a microphone that exist only for a while, counted from when they are first asked for.
/// A recording begins 1.5 s after that, as it waits for them.
#[derive(Default)]
struct LateSources {
    first: OnceLock<Instant>,
}

const LATE: Duration = Duration::from_millis(2600);
const LASTS: Duration = Duration::from_millis(2400);

impl LateSources {
    /// When it ends.
    fn is_there(&self) -> Result<Instant, SourceError> {
        let first = *self.first.get_or_init(Instant::now);
        let age = first.elapsed();
        match age >= LATE && age < LATE + LASTS {
            true => Ok(first + LATE + LASTS),
            false => Err(SourceError::NotFound("late".into())),
        }
    }
}

impl SourceProvider for LateSources {
    fn open_video(&self, _: &SourceSpec) -> Result<VideoStream, SourceError> {
        let end = self.is_there()?;
        let (tx, rx) = video_channel();
        std::thread::spawn(move || {
            while Instant::now() < end {
                let white = vec![255; 161 * 91 * 4];
                let now = MediaClock::now();
                let frame = VideoFrame::packed(161, 91, PixelFormat::Bgra8, white, now).unwrap();
                let _ = tx.try_send(frame);
                sleep(ms(20));
            }
        });
        Ok(VideoStream::new(rx))
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        if id.as_str() != "late" {
            return Err(SourceError::NotFound(id.to_string()));
        }
        let end = self.is_there()?;
        let (tx, rx) = audio_channel();
        std::thread::spawn(move || {
            let format = AudioFormat {
                sample_rate: 44_100,
                channels: 1,
            };
            while Instant::now() < end {
                let sound: Vec<f32> = (0..882).map(|n| (n as f32 * 0.1).sin() * 0.5).collect();
                let chunk = AudioChunk::new(format, sound, MediaClock::ago(ms(20))).unwrap();
                let _ = tx.try_send(chunk);
                sleep(ms(20));
            }
        });
        Ok(AudioStream::new(rx))
    }
}

struct Studio {
    recorder: Recorder,
    dir: tempfile::TempDir,
}

fn flash() -> SourceSpec {
    SourceSpec::TestPattern {
        pattern: TestPattern::Flash,
        width: 320,
        height: 180,
        fps: FrameRate::FPS_60,
    }
}

fn flash_scene() -> SceneCollection {
    let mut scene = Scene::new("Flash");
    scene.canvas = CanvasSize::new(320, 180);
    scene.fps = FrameRate::FPS_30;
    SceneCollection::of(scene.with_item(SceneItem::new(flash(), 0.0, 0.0, 320.0, 180.0)))
}

fn studio(setup: RecordingSetup, change: impl FnOnce(&mut RecorderSettings)) -> Studio {
    studio_with(LateSources::default(), setup, change)
}

fn studio_with(
    sources: impl SourceProvider,
    setup: RecordingSetup,
    change: impl FnOnce(&mut RecorderSettings),
) -> Studio {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = RecorderSettings {
        output_dir: dir.path().join("out").display().to_string(),
        encoder: EncoderPreference::Software,
        min_free_gb: 0.1,
        ..RecorderSettings::default()
    };
    change(&mut settings);
    let sources = BuiltinSources::new(sources);
    let recorder = Recorder::start(&Paths::with_root(dir.path()), settings, Arc::new(sources));
    let recorder = recorder.unwrap();
    recorder.handle().set_scenes(flash_scene()).unwrap();
    recorder.handle().set_setup(setup);
    recorder.handle().encoders(VideoCodec::H264).wait().unwrap();
    Studio { recorder, dir }
}

fn beep() -> AudioTrackSpec {
    AudioTrackSpec::new("test:beep", "Beep")
}

fn run(program: &str, args: &[&str], file: &Path) -> Vec<u8> {
    let output = Command::new(program).args(args).arg(file).output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "{program} {}: {errors}",
        file.display()
    );
    output.stdout
}

fn probe(file: &Path) -> Value {
    let args = [
        "-v",
        "error",
        "-of",
        "json",
        "-show_streams",
        "-show_format",
        "-show_chapters",
    ];
    serde_json::from_slice(&run("ffprobe", &args, file)).unwrap()
}

/// The codec, the sample rate and, for sound without loss, the bits of the first sound of a file.
fn sound_of(file: &Path) -> (String, String, u32) {
    let info = probe(file);
    let mut streams = info["streams"].as_array().unwrap().iter();
    let sound = streams.find(|s| s["codec_type"] == "audio").unwrap();
    let text = |key: &str| sound[key].as_str().unwrap_or_default().to_owned();
    let bits = text("bits_per_raw_sample").parse().unwrap_or_default();
    (text("codec_name"), text("sample_rate"), bits)
}

fn duration(probe: &Value) -> f64 {
    probe["format"]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

fn kinds(probe: &Value) -> Vec<&str> {
    let streams = probe["streams"].as_array().unwrap();
    streams
        .iter()
        .map(|s| s["codec_type"].as_str().unwrap())
        .collect()
}

/// The times of all frames of a stream.
fn times(file: &Path, stream: &str) -> Vec<f64> {
    let args = [
        "-v",
        "error",
        "-select_streams",
        stream,
        "-show_entries",
        "frame=pts_time",
        "-of",
        "csv=p=0",
    ];
    let text = String::from_utf8(run("ffprobe", &args, file)).unwrap();
    let time = |line: &str| line.trim_end_matches(',').parse().ok();
    text.lines().filter_map(time).collect()
}

/// How far packets are behind others that come before them in the file, at most.
fn disorder(file: &Path) -> f64 {
    let args = [
        "-v",
        "error",
        "-show_entries",
        "packet=dts_time",
        "-of",
        "csv=p=0",
    ];
    let text = String::from_utf8(run("ffprobe", &args, file)).unwrap();
    let (mut latest, mut worst) = (0f64, 0f64);
    for time in text
        .lines()
        .filter_map(|line| line.trim_end_matches(',').parse().ok())
    {
        latest = latest.max(time);
        worst = worst.max(latest - time);
    }
    worst
}

/// Time and brightness of every picture.
fn pictures(file: &Path) -> Vec<(f64, u8)> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-map", "0:v:0", "-vf", "scale=1:1:flags=area,format=gray"])
        .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-"])
        .output()
        .unwrap();
    let times = times(file, "v:0");
    assert_eq!(times.len(), output.stdout.len(), "{}", file.display());
    times.into_iter().zip(output.stdout).collect()
}

fn sound(file: &Path, stream: usize) -> Vec<f32> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-map", &format!("0:a:{stream}"), "-ac", "1", "-ar", "48000"])
        .args(["-f", "f32le", "-"])
        .output()
        .unwrap();
    let values = output.stdout.as_chunks::<4>().0;
    values
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect()
}

/// When the picture becomes bright.
fn flashes(file: &Path) -> Vec<f64> {
    let pictures = pictures(file);
    let pairs = pictures.windows(2);
    pairs
        .filter(|p| p[0].1 < 100 && p[1].1 >= 100)
        .map(|p| p[1].0)
        .collect()
}

/// When there is sound after silence.
fn beeps(file: &Path, stream: usize) -> Vec<f64> {
    let start = times(file, &format!("a:{stream}"))[0];
    let mut last = None;
    let mut found = Vec::new();
    for (n, value) in sound(file, stream).iter().enumerate() {
        if value.abs() > 0.1 {
            if last.is_some_and(|last| n - last > 4800) || (last.is_none() && n > 4800) {
                found.push(start + n as f64 / 48_000.0);
            }
            last = Some(n);
        }
    }
    found
}

/// Every flash has its beep less than a frame away.
fn assert_in_sync(flashes: &[f64], beeps: &[f64], at_least: usize) {
    println!("flashes {flashes:.3?}, beeps {beeps:.3?}");
    // Those at the ends may have lost their partner.
    let inner = flashes.iter().filter(|t| {
        beeps.first().is_some_and(|b| **t > b - 0.5) && beeps.last().is_some_and(|b| **t < b + 0.5)
    });
    let mut checked = 0;
    for flash in inner {
        let away = beeps
            .iter()
            .map(|b| flash - b)
            .min_by(|a, b| a.abs().total_cmp(&b.abs()));
        let away = away.unwrap();
        assert!(away.abs() <= FRAME + 0.003, "{:.1} ms apart", away * 1000.0);
        checked += 1;
    }
    assert!(checked >= at_least, "only {checked} pairs");
}

/// Every frame is at its place and none is doubled. A few may be missing: this runs without
/// optimisation, on computers that are busy with other things.
fn assert_even(file: &Path) {
    let times = times(file, "v:0");
    let mut missing = 0.0;
    for pair in times.windows(2) {
        let steps = (pair[1] - pair[0]) / FRAME;
        assert!(
            steps > 0.9 && (steps - steps.round()).abs() < 0.06,
            "{pair:?} in {}",
            file.display()
        );
        missing += steps.round() - 1.0;
    }
    println!(
        "{missing} of {} frames missing in {}",
        times.len(),
        file.display()
    );
    assert!(
        missing <= times.len() as f64 * 0.1,
        "{missing} frames are missing"
    );
}

#[test]
#[ignore = "runs ffmpeg"]
fn program_with_separate_tracks() {
    let mut tone = AudioTrackSpec::new("test:tone:440", "Tone");
    tone.in_program = false;
    tone.record_separately = true;
    let mut separate_beep = beep();
    separate_beep.record_separately = true;
    let studio = studio(
        RecordingSetup {
            call: CallRule::NOBODY,
            audio: vec![separate_beep, tone],
            sources: vec![],
            ..RecordingSetup::default()
        },
        |_| {},
    );
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    let folder = handle.start(StartOptions::default()).wait().unwrap();
    let draft = Manifest::load(&folder).unwrap();
    assert!(!draft.complete);
    sleep(ms(4000));
    let state = handle.state();
    assert_eq!(state.phase, Phase::Recording);
    assert!(
        state.bytes_written > 0 && state.elapsed > ms(3000),
        "{state:?}"
    );
    assert!(
        state.encoder.is_some() && state.disk_free.is_some(),
        "{state:?}"
    );
    let saved = handle.stop().wait().unwrap();
    assert_eq!(saved.folder, folder);
    let file = saved.program.unwrap();
    let info = probe(&file);
    assert_eq!(kinds(&info), ["video", "audio", "audio", "audio"]);
    let titles: Vec<_> = (1..4)
        .map(|n| &info["streams"][n]["tags"]["title"])
        .collect();
    assert_eq!(titles, ["Program", "Beep", "Tone"]);
    let manifest = Manifest::load(&folder).unwrap();
    assert!(manifest.complete);
    let length = manifest.duration_ms as f64 / 1000.0;
    assert!((3.9..5.5).contains(&length), "{length}");
    assert!(
        (duration(&info) - length).abs() < 0.05,
        "{} {length}",
        duration(&info)
    );
    assert_even(&file);
    let flashes = flashes(&file);
    assert_in_sync(&flashes, &beeps(&file, 0), 2);
    assert_in_sync(&flashes, &beeps(&file, 1), 2);
    let tone = sound(&file, 2);
    let silent = tone[4800..].iter().fold(0f32, |max, v| max.max(v.abs())) < 0.05;
    assert!(!silent, "the tone is missing");
    let events: Vec<_> = events.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RecorderEvent::Finished { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RecorderEvent::Failed { .. })),
        "{events:?}"
    );
}

#[test]
#[ignore = "runs ffmpeg"]
fn pause_marks_and_mp4() {
    let studio = studio(
        RecordingSetup {
            call: CallRule::NOBODY,
            audio: vec![beep()],
            sources: vec![],
            ..RecordingSetup::default()
        },
        |settings| settings.container = Container::Mp4,
    );
    let handle = studio.recorder.handle();
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(1700));
    let first = handle.mark(Some("The = first".into())).wait().unwrap();
    handle.pause().wait().unwrap();
    assert_eq!(handle.state().phase, Phase::Paused);
    sleep(ms(1350));
    handle.resume().wait().unwrap();
    sleep(ms(2200));
    handle.mark(None).wait().unwrap();
    sleep(ms(300));
    let saved = handle.stop().wait().unwrap();
    let file = saved.program.unwrap();
    assert_eq!(file.extension().unwrap(), "mp4");
    let info = probe(&file);
    assert_eq!(kinds(&info)[..2], ["video", "audio"]);
    let length = duration(&info);
    assert!((4.1..5.4).contains(&length), "{length}");
    assert_even(&file);
    assert_in_sync(&flashes(&file), &beeps(&file, 0), 2);
    let chapters = info["chapters"].as_array().unwrap();
    let titles: Vec<_> = chapters
        .iter()
        .map(|c| c["tags"]["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Start", "The = first", "Mark 2"]);
    let start: f64 = chapters[1]["start_time"].as_str().unwrap().parse().unwrap();
    assert!((start - first.as_secs_f64()).abs() < 0.002);
    let files: Vec<PathBuf> = std::fs::read_dir(&saved.folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 2, "{files:?}");
}

#[test]
#[ignore = "runs ffmpeg"]
fn sources_in_their_own_files() {
    let ann = Person {
        user_id: "7".into(),
        name: "Ann".into(),
        ..Person::default()
    };
    let studio = studio(
        RecordingSetup {
            call: CallRule::NOBODY,
            audio: vec![],
            sources: vec![
                IsoSource::video("Screen", flash()).with_audio("test:beep"),
                IsoSource::video("Camera", SourceSpec::Camera { id: "late".into() })
                    .with_audio("late")
                    .owned_by(ann.clone()),
                IsoSource::audio("Voice", "late", SourceKind::DiscordUserAudio)
                    .owned_by(ann.clone()),
                IsoSource::audio("Beep", "test:beep", SourceKind::AppAudio),
                IsoSource::audio("Nobody", "missing", SourceKind::Microphone),
            ],
            ..RecordingSetup::default()
        },
        |settings| {
            settings.record_program = false;
            settings.record_sources = true;
        },
    );
    let handle = studio.recorder.handle();
    handle.set_call(Some(CallInfo {
        guild_id: Some("1".into()),
        guild_name: "Guild".into(),
        channel_id: Some("2".into()),
        channel_name: "General".into(),
        ..CallInfo::default()
    }));
    handle.set_participants(vec![ParticipantState {
        person: ann,
        ..ParticipantState::default()
    }]);
    let folder = handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(2000));
    // One more while it is running.
    let mut setup = handle.setup();
    let tone = IsoSource::audio("Tone", "test:tone:440", SourceKind::SystemAudio);
    setup.sources.push(tone);
    handle.set_setup(setup);
    sleep(ms(3500));
    let saved = handle.stop().wait().unwrap();
    assert_eq!(saved.program, None);
    assert!(folder.starts_with(studio.dir.path().join("out/Server Guild (1)/General (2)")));
    let manifest = Manifest::load(&folder).unwrap();
    println!("{}", serde_json::to_string_pretty(&manifest).unwrap());
    let length = manifest.duration_ms as f64 / 1000.0;
    let mut files: Vec<_> = manifest.tracks.iter().map(|t| t.file.as_str()).collect();
    files.sort_unstable();
    assert_eq!(
        files,
        [
            "Ann (7)/audio.flac",
            "Ann (7)/camera.mkv",
            "Beep/stream audio.flac",
            "Screen/stream.mkv",
            "Tone/stream audio.flac",
        ]
    );
    assert_eq!(manifest.full_audio.as_deref(), Some("all audio.flac"));
    assert_eq!(manifest.participants.len(), 1);
    // All of them have the same start and end.
    for file in files.iter().chain(&["all audio.flac"]) {
        let info = probe(&folder.join(file));
        assert!(
            (duration(&info) - length).abs() < 0.06,
            "{file}: {} {length}",
            duration(&info)
        );
    }

    let screen = folder.join("Screen/stream.mkv");
    assert_even(&screen);
    let in_file = flashes(&screen);
    assert_in_sync(&in_file, &beeps(&screen, 0), 3);
    assert_in_sync(
        &in_file,
        &beeps(&folder.join("Beep/stream audio.flac"), 0),
        3,
    );

    let camera = folder.join("Ann (7)/camera.mkv");
    let info = probe(&camera);
    assert_eq!(
        (&info["streams"][0]["width"], &info["streams"][0]["height"]),
        (&162.into(), &92.into())
    );
    let seen = pictures(&camera);
    let first = seen.iter().find(|p| p.1 > 200).unwrap().0;
    let last = seen.iter().rfind(|p| p.1 > 200).unwrap().0;
    let voice = sound(&folder.join("Ann (7)/audio.flac"), 0);
    let heard = |n: usize| n as f64 / 48_000.0;
    let from = heard(voice.iter().position(|v| v.abs() > 0.2).unwrap());
    let to = heard(voice.iter().rposition(|v| v.abs() > 0.2).unwrap());
    println!("seen {first:.3} to {last:.3}, heard {from:.3} to {to:.3}, of {length}");
    assert!(
        first > 0.3 && last < length - 0.5,
        "no black before or after"
    );
    assert!((to - from - (last - first)).abs() < 0.3);
    let track = manifest
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::CameraVideo)
        .unwrap();
    assert!((track.start_offset_ms as f64 / 1000.0 - first).abs() <= FRAME + 0.002);

    let tone = sound(&folder.join("Tone/stream audio.flac"), 0);
    let begin = heard(tone.iter().position(|v| v.abs() > 0.1).unwrap());
    assert!(
        (1.8..3.5).contains(&begin),
        "the added source begins at {begin}"
    );
}

#[test]
#[ignore = "runs ffmpeg"]
fn split_mode_records_every_source_apart() {
    let window = SourceSpec::Window {
        id: "gone".into(),
        title: "Gone".into(),
    };
    let mut split = SplitSetup {
        sources: vec![
            IsoSource::video("Screen", flash()),
            IsoSource::video("Camera", SourceSpec::Camera { id: "late".into() }),
            IsoSource::audio("Microphone", "test:beep", SourceKind::Microphone),
            IsoSource::audio("Nobody", "missing", SourceKind::AppAudio),
        ],
        fps: FrameRate::FPS_60,
        ..SplitSetup::default()
    };
    let studio = studio(
        RecordingSetup {
            // None of this belongs to split mode.
            audio: vec![beep()],
            sources: vec![IsoSource::video("Other", window)],
            mode: RecorderMode::Split,
            split: split.clone(),
            ..RecordingSetup::default()
        },
        |settings| settings.source_fps = 10,
    );
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    let folder = handle.start(StartOptions::default()).wait().unwrap();
    let health = |name: &str| {
        let tracks = handle.state().tracks;
        let track = tracks.into_iter().find(|track| track.name == name);
        track.unwrap_or_else(|| panic!("no track {name}"))
    };
    sleep(ms(600));
    assert_eq!(handle.state().mode, RecorderMode::Split);
    assert_eq!(handle.state().tracks.len(), 4);
    assert_eq!(health("Camera").health, TrackHealth::Waiting);
    let until = |name: &str, wanted: TrackHealth| {
        let end = Instant::now() + ms(6000);
        while health(name).health != wanted {
            assert!(Instant::now() < end, "{name} is not {wanted:?}");
            sleep(ms(50));
        }
    };
    until("Camera", TrackHealth::Recording);
    sleep(ms(600));
    assert_eq!(health("Camera").size, Some(CanvasSize::new(162, 92)));
    let nobody = health("Nobody");
    assert_eq!(nobody.health, TrackHealth::Waiting);
    assert!(nobody.problem.unwrap().contains("missing"));
    let screen = health("Screen");
    let frames = screen.frames.unwrap();
    println!("{frames:?}");
    assert_eq!(
        (screen.health, frames.wanted),
        (TrackHealth::Recording, 60.0)
    );
    assert!(frames.composed > 100 && frames.lost() == 0);
    // One more, and the other mode for the next recording: this one stays what it is.
    let more = SourceSpec::TestPattern {
        pattern: TestPattern::Flash,
        width: 160,
        height: 90,
        fps: FrameRate::FPS_60,
    };
    split.sources.push(IsoSource::video("More", more));
    let mut setup = handle.setup();
    setup.split = split;
    setup.mode = RecorderMode::Standard;
    handle.set_setup(setup);
    handle.pause().wait().unwrap();
    sleep(ms(700));
    handle.resume().wait().unwrap();
    until("Camera", TrackHealth::Interrupted);
    sleep(ms(2500));
    // Not the length of the recording, in which it was only for a while.
    let (all, camera) = (handle.state().elapsed, health("Camera").recorded);
    assert!(camera > ms(400) && camera < LASTS + ms(700), "{camera:?}");
    assert!(all > camera + ms(2000), "{all:?}");
    assert!(health("Screen").recorded + ms(700) > all);
    let saved = handle.stop().wait().unwrap();
    assert_eq!((saved.program, saved.folder), (None, folder.clone()));

    let manifest = Manifest::load(&folder).unwrap();
    let mut files: Vec<_> = manifest.tracks.iter().map(|t| t.file.as_str()).collect();
    files.sort_unstable();
    assert_eq!(
        files,
        [
            "Camera/camera.mkv",
            "Microphone/audio.flac",
            "More/stream.mkv",
            "Screen/stream.mkv",
        ]
    );
    assert_eq!((manifest.full_audio, manifest.program), (None, None));
    let length = manifest.duration_ms as f64 / 1000.0;
    for file in &files {
        let info = probe(&folder.join(file));
        assert!((duration(&info) - length).abs() < 0.06, "{file}");
        let rate = &info["streams"][0]["avg_frame_rate"];
        assert!(!file.ends_with("mkv") || rate == "60/1", "{file}: {rate}");
    }
    // The pause took the same out of all of them.
    let in_file = flashes(&folder.join("Screen/stream.mkv"));
    let heard = beeps(&folder.join("Microphone/audio.flac"), 0);
    assert_in_sync(&in_file, &heard, 3);
    let mut failed = Vec::new();
    for event in events.drain() {
        match event {
            RecorderEvent::Failed { .. } | RecorderEvent::RateMissed { .. } => failed.push(event),
            // From the moment on in which it was asked for.
            RecorderEvent::State(state) if state.phase != Phase::Idle => {
                assert_eq!(state.mode, RecorderMode::Split, "{:?}", state.phase);
            }
            _ => {}
        }
    }
    assert_eq!(failed, []);
}

#[test]
#[ignore = "runs ffmpeg"]
fn a_replay_of_split_mode() {
    let studio = studio(
        RecordingSetup {
            mode: RecorderMode::Split,
            split: SplitSetup {
                sources: vec![
                    IsoSource::video("Screen", flash()),
                    IsoSource::audio("Beep", "test:beep", SourceKind::AppAudio),
                    // It comes when the buffer has been filled for a while. And its name is taken.
                    IsoSource::video("manifest.json", SourceSpec::Camera { id: "late".into() }),
                ],
                ..SplitSetup::default()
            },
            ..RecordingSetup::default()
        },
        |_| {},
    );
    let handle = studio.recorder.handle();
    handle.start_replay().wait().unwrap();
    sleep(ms(4000));
    let saved = handle.save_replay(None).wait().unwrap();
    assert_eq!(saved.program, None);
    let manifest = Manifest::load(&saved.folder).unwrap();
    assert_eq!(manifest.tracks.len(), 3);
    for track in &manifest.tracks {
        let is_late = track.label == "manifest.json";
        let info = probe(&saved.folder.join(&track.file));
        let first = info["format"]["start_time"].as_str().unwrap();
        let first = (first.parse::<f64>().unwrap() * 1000.0).round() as u64;
        println!("{} {first} {track:?}", track.file);
        assert!(first.abs_diff(track.file_start_ms) <= 1, "{track:?}");
        assert_eq!(track.file_start_ms > 500, is_late, "{track:?}");
        let across = info["streams"][0]["width"].as_u64();
        assert_eq!(track.width.map(u64::from), across, "{track:?}");
        assert_eq!(track.fps.is_some(), across.is_some(), "{track:?}");
        let seen = track.start_offset_ms;
        assert!(!is_late || seen.abs_diff(first) < 100, "{track:?}");
    }
    let screen = flashes(&saved.folder.join("Screen/stream.mkv"));
    let beep = beeps(&saved.folder.join("Beep/stream audio.flac"), 0);
    assert_in_sync(&screen, &beep, 2);
}

fn replay(storage: ReplayStorage) {
    let studio = studio(
        RecordingSetup {
            call: CallRule::NOBODY,
            audio: vec![beep()],
            sources: vec![
                IsoSource::video("Screen", flash()).with_audio("test:beep"),
                IsoSource::audio("Beep", "test:beep", SourceKind::AppAudio),
            ],
            ..RecordingSetup::default()
        },
        |settings| {
            settings.replay_seconds = 5;
            settings.replay_sources = true;
            settings.replay_storage = storage;
        },
    );
    let handle = studio.recorder.handle();
    assert!(matches!(
        handle.save_replay(None).wait(),
        Err(RecorderError::ReplayOff)
    ));
    handle.start_replay().wait().unwrap();
    sleep(ms(5000));
    // Both at once.
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(4000));
    handle.mark(Some("There".into())).wait().unwrap();
    sleep(ms(500));
    let state = handle.state();
    assert!(
        state.replay.active && state.replay.buffered >= ms(4500),
        "{state:?}"
    );
    let first = handle.save_replay(None);
    sleep(ms(1000));
    let second = handle.save_replay(Some(ms(2000)));
    let (first, second) = (first.wait().unwrap(), second.wait().unwrap());
    let recording = handle.stop().wait().unwrap();
    handle.stop_replay().wait().unwrap();

    let file = first.program.unwrap();
    let manifest = Manifest::load(&first.folder).unwrap();
    assert_eq!(
        (manifest.kind.as_str(), manifest.complete),
        ("replay", true)
    );
    let length = manifest.duration_ms as f64 / 1000.0;
    assert!((5.0..7.1).contains(&length), "{length}");
    let info = probe(&file);
    // Some frames after the end stay, as those before are made from them.
    assert!(
        (duration(&info) - length).abs() < 0.25,
        "{} {length}",
        duration(&info)
    );
    assert_eq!(kinds(&info), ["video", "audio"]);
    assert_eq!(info["chapters"][1]["tags"]["title"], "There");
    assert_even(&file);
    let program = flashes(&file);
    assert_in_sync(&program, &beeps(&file, 0), 4);
    // The single sources line up with the program.
    let screen = first.folder.join("Screen/stream.mkv");
    assert_even(&screen);
    assert_in_sync(&flashes(&screen), &beeps(&screen, 0), 4);
    assert_in_sync(&program, &beeps(&screen, 0), 4);
    let sound = first.folder.join("Beep/stream audio.flac");
    assert_in_sync(&program, &beeps(&sound, 0), 4);
    let heard = duration(&probe(&sound));
    assert!((heard - length).abs() < 0.12, "{heard} {length}");

    let short = second.program.unwrap();
    assert!((2.0..4.1).contains(&duration(&probe(&short))));
    assert_even(&short);

    let recorded = recording.program.unwrap();
    assert_even(&recorded);
    assert_in_sync(&flashes(&recorded), &beeps(&recorded, 0), 4);
    let cache = studio.dir.path().join("cache/recorder/replay");
    let Studio { recorder, dir } = studio;
    drop(recorder);
    let left = std::fs::read_dir(cache).map_or(0, Iterator::count);
    assert_eq!(left, 0);
    drop(dir);
}

#[test]
#[ignore = "runs ffmpeg"]
fn instant_replay_from_memory() {
    replay(ReplayStorage::Memory);
}

#[test]
#[ignore = "runs ffmpeg"]
fn instant_replay_from_disk() {
    replay(ReplayStorage::Disk);
}

/// The encoder a user gets who changes nothing, in every video format.
#[test]
#[ignore = "runs ffmpeg and uses the graphics card"]
fn every_codec_with_the_best_encoder() {
    for (codec, name) in [
        (VideoCodec::H264, "h264"),
        (VideoCodec::Hevc, "hevc"),
        (VideoCodec::Av1, "av1"),
    ] {
        let setup = RecordingSetup {
            call: CallRule::NOBODY,
            audio: vec![beep()],
            sources: vec![],
            ..RecordingSetup::default()
        };
        let studio = studio(setup, |settings| {
            settings.codec = codec;
            settings.encoder = EncoderPreference::Auto;
            settings.container = Container::Mp4;
        });
        let handle = studio.recorder.handle();
        handle.start(StartOptions::default()).wait().unwrap();
        sleep(ms(2500));
        println!("{}: {:?}", name, handle.state().encoder);
        let saved = handle.stop().wait().unwrap();
        let file = saved.program.unwrap();
        let info = probe(&file);
        assert_eq!(info["streams"][0]["codec_name"], name);
        if codec == VideoCodec::Hevc {
            assert_eq!(info["streams"][0]["codec_tag_string"], "hvc1");
        }
        assert_even(&file);
        assert_in_sync(&flashes(&file), &beeps(&file, 0), 1);
    }
}

#[test]
#[ignore = "runs ffmpeg"]
fn dropping_the_recorder_completes_the_file() {
    let studio = studio(RecordingSetup::default(), |_| {});
    let events = studio.recorder.handle().subscribe();
    let folder = studio
        .recorder
        .handle()
        .start(StartOptions::default())
        .wait()
        .unwrap();
    sleep(ms(1500));
    drop(studio.recorder);
    let manifest = Manifest::load(&folder).unwrap();
    let events: Vec<_> = events.try_iter().collect();
    assert!(manifest.complete, "{events:?}");
    assert_eq!(
        manifest.tracks.len(),
        1,
        "something for viewers that know no program"
    );
    let info = probe(&folder.join(manifest.program.unwrap().file));
    assert_eq!(kinds(&info), ["video", "audio"], "sound may come later");
    assert!(duration(&info) > 1.4);
}

/// Kills the ffmpeg that writes a file, like a crash of the graphics driver would.
#[cfg(target_os = "linux")]
fn kill_writer(file: &Path) {
    let name = file.display().to_string();
    let writes_it = |process: &PathBuf| {
        let line = std::fs::read(process.join("cmdline")).unwrap_or_default();
        String::from_utf8_lossy(&line).contains(&name)
    };
    let processes = std::fs::read_dir("/proc").unwrap();
    let mut found = processes
        .flatten()
        .map(|entry| entry.path())
        .filter(writes_it);
    let process = found.next().expect("ffmpeg is running");
    let status = Command::new("kill")
        .arg("-KILL")
        .arg(process.file_name().unwrap())
        .status();
    assert!(status.unwrap().success());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "runs ffmpeg"]
fn a_dead_encoder_is_replaced() {
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![beep()],
        sources: vec![],
        ..RecordingSetup::default()
    };
    let studio = studio(setup, |_| {});
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    let folder = handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(4000));
    kill_writer(&folder.join("program.mkv"));
    sleep(ms(4500));
    let dropped = handle.state().dropped_frames;
    let saved = handle.stop().wait().unwrap();
    let events: Vec<_> = events.try_iter().collect();
    let replaced = |e: &RecorderEvent| {
        matches!(e, RecorderEvent::EncoderReplaced { file: Some(file), encoder: Some(_), .. }
            if file == "program_2.mkv")
    };
    assert!(events.iter().any(replaced), "{events:?}");
    assert_eq!(saved.more_files, [saved.folder.join("program_2.mkv")]);

    let manifest = Manifest::load(&saved.folder).unwrap();
    assert!(manifest.complete);
    let take = Take::load(&saved.folder, &manifest).unwrap();
    let program = manifest.program.unwrap();
    assert_eq!(program.more_files, ["program_2.mkv"]);
    assert_eq!(program.fps, Some(FrameRate::FPS_30));
    // A viewer that knows only tracks finds both, one after the other.
    let [one, two] = &manifest.tracks[..] else {
        panic!("{:?}", manifest.tracks);
    };
    assert_eq!((&*one.file, &*two.file), ("program.mkv", "program_2.mkv"));
    assert_eq!(one.start_offset_ms, 0);
    assert_eq!(one.duration_ms, two.start_offset_ms);
    assert_eq!(program.more_from_ms, [two.start_offset_ms]);
    // For the player they are one video.
    let [tile] = &take.tiles[..] else {
        panic!("{:?}", take.tiles);
    };
    assert_eq!(
        (tile.id.as_str(), tile.size()),
        (deck_recorder::takes::PROGRAM, Some((320, 180)))
    );
    assert_eq!(tile.parts[1].from, ms(two.start_offset_ms));
    assert_eq!(two.start_offset_ms + two.duration_ms, manifest.duration_ms);
    // What the dead one had not written is counted.
    let kept = times(&folder.join("program.mkv"), "v:0").len() as f64;
    let lost = two.start_offset_ms as f64 / 1000.0 * FPS - kept;
    println!("{dropped} frames counted, {lost} missing");
    assert!(
        dropped > 0 && (dropped as f64) > lost - 3.0,
        "{dropped} {lost}"
    );
    // What was written before is there, without an end or an index.
    let first = folder.join("program.mkv");
    let before = times(&first, "v:0").len();
    assert!(before as f64 > 1.0 * FPS, "only {before} frames survived");
    // The second file is as long as the recording, and in sync where it has something.
    let second = folder.join("program_2.mkv");
    let length = manifest.duration_ms as f64 / 1000.0;
    let got = duration(&probe(&second));
    assert!((got - length).abs() < 0.05, "{got} {length}");
    // The new encoder may have started during a flash, of which only the end is there.
    let flashes = flashes(&second);
    assert_in_sync(&flashes[1..], &beeps(&second, 0), 2);
}

/// Cameras by their id: `hd` sends 1080p from some seconds after it was first asked for, `slow`
/// never sends anything, and the others send at once. Counts those that are open.
#[derive(Default)]
struct Cameras {
    first: OnceLock<Instant>,
    open: Arc<AtomicUsize>,
}

const HD_AFTER: Duration = Duration::from_millis(14_500);

struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SourceProvider for Cameras {
    fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError> {
        let SourceSpec::Camera { id } = spec else {
            return Err(SourceError::NotFound("camera".into()));
        };
        let from = match id.as_str() {
            "hd" => *self.first.get_or_init(Instant::now) + HD_AFTER,
            "slow" => Instant::now() + ms(3_600_000),
            _ => Instant::now(),
        };
        let (width, height) = match id.as_str() {
            "hd" => (1920, 1080),
            "grows" => (320, 180),
            _ => (64, 48),
        };
        let grows_at = Instant::now() + ms(4500);
        let grows = id.as_str() == "grows";
        self.open.fetch_add(1, Ordering::SeqCst);
        let guard = Open(self.open.clone());
        let (tx, rx) = video_channel();
        std::thread::spawn(move || {
            let white: Vec<u8> = vec![255; width as usize * height as usize * 4];
            let white =
                VideoFrame::packed(width, height, PixelFormat::Bgra8, white, ms(0)).unwrap();
            let larger = vec![255; 640 * 360 * 4];
            let larger = VideoFrame::packed(640, 360, PixelFormat::Bgra8, larger, ms(0)).unwrap();
            loop {
                sleep(ms(20));
                let picture = match grows && Instant::now() > grows_at {
                    true => &larger,
                    false => &white,
                };
                let frame = picture.clone().with_pts(MediaClock::now());
                let sent =
                    Instant::now() < from || tx.try_send(frame).is_ok() || !tx.is_disconnected();
                if !sent || tx.is_disconnected() {
                    return;
                }
            }
        });
        Ok(VideoStream::new(rx).with_guard(guard))
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        Err(SourceError::NotFound(id.to_string()))
    }
}

fn camera(id: &str) -> IsoSource {
    IsoSource::video(id, SourceSpec::Camera { id: id.into() })
}

fn failures(events: &flume::Receiver<RecorderEvent>) -> Vec<RecorderEvent> {
    let failed = |event: &RecorderEvent| matches!(event, RecorderEvent::Failed { .. });
    events.try_iter().filter(failed).collect()
}

/// The camera is turned on long after its microphone.
#[test]
#[ignore = "runs ffmpeg"]
fn a_late_picture_keeps_its_size_and_the_sound_before_it() {
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![],
        sources: vec![
            camera("hd").with_audio("test:beep"),
            IsoSource::audio("Beep", "test:beep", SourceKind::AppAudio),
            camera("slow").with_audio("test:beep"),
        ],
        ..RecordingSetup::default()
    };
    let studio = studio_with(Cameras::default(), setup, |settings| {
        settings.record_program = false;
        settings.record_sources = true;
        settings.replay_sources = true;
        settings.replay_seconds = 30;
        // What comes before the picture must not be stored with loss on its way into the video.
        settings.audio_codec = AudioCodec::Flac;
        settings.audio_files = AudioFileFormat::Mp3;
    });
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    handle.start_replay().wait().unwrap();
    let folder = handle.start(StartOptions::default()).wait().unwrap();
    let begun = Instant::now();
    // After five seconds without a picture, or later on a busy computer.
    while !folder.join("hd/camera.flac").exists() {
        assert!(begun.elapsed() < ms(9000), "the sound by itself");
        sleep(ms(50));
    }
    // ffmpeg writes the beginning of a file a little later.
    while folder.join("hd/camera.flac").metadata().unwrap().len() == 0 {
        assert!(begun.elapsed() < ms(12_000), "something in the file");
        sleep(ms(50));
    }
    assert_eq!(sound_of(&folder.join("hd/camera.flac")).2, 24);
    assert!(!folder.join("hd/camera.mp3").exists());
    sleep(ms(16_700).saturating_sub(begun.elapsed()));
    let replay = handle.save_replay(None).wait().unwrap();
    let saved = handle.stop().wait().unwrap();
    handle.stop_replay().wait().unwrap();
    assert_eq!(failures(&events), []);
    for folder in [saved.folder, replay.folder] {
        let manifest = Manifest::load(&folder).unwrap();
        let length = manifest.duration_ms as f64 / 1000.0;
        let track = |id: &str| manifest.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(manifest.tracks.len(), 3, "{:?}", manifest.tracks);
        assert_eq!(track("hd/camera").file, "hd/camera.mkv");
        assert!(!folder.join("hd/camera.flac").exists());
        let file = folder.join("hd/camera.mkv");
        let info = probe(&file);
        let size = (&info["streams"][0]["width"], &info["streams"][0]["height"]);
        assert_eq!(size, (&1920.into(), &1080.into()));
        assert!((duration(&info) - length).abs() < 0.25, "{info} {length}");
        assert!(times(&file, "a:0")[0] < 0.1);
        assert_eq!(sound_of(&file), ("flac".into(), "48000".into(), 24));
        let want = beeps(&folder.join("Beep/stream audio.mp3"), 0);
        let got = beeps(&file, 0);
        println!("{want:.3?} {got:.3?}");
        assert_in_sync(&want, &got, 8);
        let first = pictures(&file).iter().find(|p| p.1 > 200).unwrap().0;
        let seen = track("hd/camera").start_offset_ms as f64 / 1000.0;
        assert!((first - seen).abs() <= FRAME + 0.002, "{first} {seen}");
        assert!(first > 11.0, "{first}");
        if manifest.kind == "recording" {
            let disorder = disorder(&file);
            assert!(
                disorder < 1.0,
                "packets are {disorder} s away from their place"
            );
        }

        // This one never had a picture.
        let sound = track("slow/camera");
        assert_eq!(sound.kind, TrackKind::StreamAudio);
        assert_eq!(sound.file, "slow/camera.mp3");
        assert_eq!(sound_of(&folder.join(&sound.file)).0, "mp3");
        assert!(!folder.join("slow/camera.flac").exists());
        let got = beeps(&folder.join(&sound.file), 0);
        assert_in_sync(&want, &got, 8);
    }
}

/// A stream begins small and gets better.
#[test]
#[ignore = "runs ffmpeg"]
fn a_source_that_grows_goes_on_in_a_larger_file() {
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![],
        sources: vec![camera("grows").with_audio("test:beep")],
        ..RecordingSetup::default()
    };
    let studio = studio_with(Cameras::default(), setup, |settings| {
        settings.record_program = false;
        settings.record_sources = true;
        settings.replay_sources = true;
        settings.replay_seconds = 30;
    });
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    handle.start_replay().wait().unwrap();
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(9000));
    let replay = handle.save_replay(None).wait().unwrap();
    let saved = handle.stop().wait().unwrap();
    assert_eq!(failures(&events), []);
    for folder in [saved.folder, replay.folder] {
        let manifest = Manifest::load(&folder).unwrap();
        println!("{:#?}", manifest.tracks);
        let [small, large] = &manifest.tracks[..] else {
            panic!("{:?}", manifest.tracks);
        };
        assert_eq!(large.file, "grows/camera 2.mkv");
        let size = |file: &str| {
            let info = probe(&folder.join(file));
            let stream = &info["streams"][0];
            (stream["width"].as_i64(), stream["height"].as_i64())
        };
        assert_eq!(size(&small.file), (Some(320), Some(180)));
        assert_eq!(size(&large.file), (Some(640), Some(360)));
        // The player shows both as one video with one sound.
        let take = Take::load(&folder, &manifest).unwrap();
        assert_eq!((take.tiles.len(), take.sounds.len()), (1, 1));
        let sizes = take.tiles[0].parts.iter().filter_map(|part| part.picture);
        let sizes: Vec<_> = sizes
            .map(|picture| (picture.width, picture.height))
            .collect();
        assert_eq!(sizes, [(320, 180), (640, 360)]);
        // One goes on where the other ends, and both have their sound.
        let end = small.start_offset_ms + small.duration_ms;
        assert!(end.abs_diff(large.start_offset_ms) <= 40, "{end}");
        assert!(large.duration_ms > 1500);
        let file = folder.join(&large.file);
        let first = pictures(&file).iter().find(|p| p.1 > 200).unwrap().0;
        let start = large.start_offset_ms as f64 / 1000.0;
        assert!((first - start).abs() <= 2.0 * FRAME, "{first} {start}");
        assert!(!beeps(&file, 0).is_empty() && !beeps(&folder.join(&small.file), 0).is_empty());
    }
}

/// Stopped before it was clear that there would be no picture.
#[test]
#[ignore = "runs ffmpeg"]
fn a_short_recording_keeps_the_sound_of_a_source_without_a_picture() {
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![],
        sources: vec![camera("slow").with_audio("test:beep")],
        ..RecordingSetup::default()
    };
    let studio = studio_with(Cameras::default(), setup, |settings| {
        settings.record_sources = true;
    });
    let handle = studio.recorder.handle();
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(2200));
    let saved = handle.stop().wait().unwrap();
    let manifest = Manifest::load(&saved.folder).unwrap();
    let [sound] = &manifest.tracks[..] else {
        panic!("{:?}", manifest.tracks);
    };
    let file = saved.folder.join(&sound.file);
    let length = manifest.duration_ms as f64 / 1000.0;
    assert!((duration(&probe(&file)) - length).abs() < 0.1);
    // In the format that is set, although it waited with 24 bit.
    assert_eq!(sound.file, "slow/camera.flac");
    assert_eq!(sound_of(&file), ("flac".into(), "48000".into(), 16));
    assert!(!beeps(&file, 0).is_empty());
}

/// Nobody is selected: whoever is in the call or joins it is recorded.
#[test]
#[ignore = "runs ffmpeg"]
fn everyone_in_the_call_is_recorded_without_being_selected() {
    let studio = studio_with(Cameras::default(), RecordingSetup::default(), |settings| {
        settings.record_program = false;
        settings.record_sources = true;
    });
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    let somebody = |name: &str| {
        let sound = match name {
            "ann" => "test:tone:440",
            _ => "test:tone:660",
        };
        let person = Person {
            user_id: name.into(),
            name: name.into(),
            ..Person::default()
        };
        let voice = IsoSource::audio("Voice", sound, SourceKind::DiscordUserAudio);
        let video = camera(name);
        ParticipantState {
            sources: vec![
                voice.owned_by(person.clone()),
                video.owned_by(person.clone()),
            ],
            person,
            ..ParticipantState::default()
        }
    };
    // It can begin before the call.
    handle.start(StartOptions::default()).wait().unwrap();
    assert!(handle.state().waits_for_call);
    sleep(ms(500));
    let call = |name: &str| CallInfo {
        channel_name: name.into(),
        ..CallInfo::default()
    };
    handle.set_call(Some(call("Lounge")));
    handle.set_participants(vec![somebody("ann")]);
    sleep(ms(2500));
    handle.set_participants(vec![somebody("ann"), somebody("ben")]);
    sleep(ms(3000));
    assert!(!handle.state().waits_for_call);
    handle.set_participants(vec![somebody("ben")]);
    handle.set_call(Some(call("Another")));
    sleep(ms(1500));
    let saved = handle.stop().wait().unwrap();
    assert_eq!(failures(&events), []);
    let manifest = Manifest::load(&saved.folder).unwrap();
    let mut files: Vec<_> = manifest.tracks.iter().map(|t| t.file.as_str()).collect();
    files.sort_unstable();
    println!("{:#?}", manifest.tracks);
    let wanted = [
        "ann (ann)/audio.flac",
        "ann (ann)/camera.mkv",
        "ben (ben)/audio.flac",
    ];
    assert_eq!(files[..3], wanted);
    assert_eq!(files[3..], ["ben (ben)/camera.mkv"]);
    assert_eq!(manifest.call.channel_name, "Lounge");
}

#[test]
#[ignore = "runs ffmpeg"]
fn a_recording_that_waited_for_nobody_says_so() {
    let studio = studio(RecordingSetup::default(), |settings| {
        settings.record_program = false;
        settings.record_sources = true;
    });
    let handle = studio.recorder.handle();
    let folder = handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(500));
    let error = handle.stop().wait().unwrap_err().to_string();
    assert!(error.contains("nobody was in a call"), "{error}");
    assert!(!folder.exists());

    // Split mode is not about calls.
    let mut split = RecordingSetup {
        mode: RecorderMode::Split,
        ..RecordingSetup::default()
    };
    split.split.rules.apps = true;
    handle.set_setup(split);
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(300));
    let error = handle.stop().wait().unwrap_err().to_string();
    assert!(
        error.contains("nothing that the rules are about"),
        "{error}"
    );

    // Without the rule there is nothing to wait for.
    handle.set_setup(RecordingSetup {
        call: CallRule::NOBODY,
        ..RecordingSetup::default()
    });
    let refused = handle.start(StartOptions::default()).wait();
    assert!(matches!(refused, Err(RecorderError::NothingToRecord)));
}

#[test]
#[ignore = "runs ffmpeg"]
fn sound_can_be_added_while_it_runs() {
    let studio = studio(RecordingSetup::default(), |_| {});
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    handle.start_replay().wait().unwrap();
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(500));
    let mut setup = handle.setup();
    setup
        .audio
        .push(AudioTrackSpec::new("test:tone:440", "Tone"));
    handle.set_setup(setup.clone());
    sleep(ms(3000));
    let loudest = |file: &Path, stream| {
        let sound = sound(file, stream);
        sound.iter().fold(0f32, |max, v| max.max(v.abs()))
    };
    let replay = handle.save_replay(None).wait().unwrap();
    let recording = handle.stop().wait().unwrap();
    for saved in [replay, recording] {
        let file = saved.program.unwrap();
        assert_eq!(kinds(&probe(&file)), ["video", "audio"]);
        assert!(loudest(&file, 0) > 0.05, "{}", file.display());
    }

    // A stream of its own needs a new buffer.
    setup.audio[0].record_separately = true;
    handle.set_setup(setup);
    sleep(ms(3500));
    let file = handle.save_replay(None).wait().unwrap().program.unwrap();
    assert_eq!(kinds(&probe(&file)), ["video", "audio", "audio"]);
    assert!(loudest(&file, 1) > 0.05);
    assert_eq!(failures(&events), []);
}

#[test]
#[ignore = "runs ffmpeg"]
fn a_replay_buffer_closes_removed_sources() {
    let cameras = Cameras::default();
    let open = cameras.open.clone();
    let count = || open.load(Ordering::SeqCst);
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![],
        sources: vec![camera("a"), camera("b")],
        ..RecordingSetup::default()
    };
    let studio = studio_with(cameras, setup.clone(), |settings| {
        settings.replay_sources = true;
        settings.replay_seconds = 5;
    });
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    handle.start_replay().wait().unwrap();
    sleep(ms(3000));
    assert_eq!(count(), 2);

    // Another name is another file, but not another camera or a second encoder at the same time.
    let mut changed = setup.clone();
    changed.sources[1].name = "c".into();
    let tone = IsoSource::audio("Tone", "test:tone:440", SourceKind::SystemAudio);
    changed.sources.push(tone);
    handle.set_setup(changed.clone());
    sleep(ms(1500));
    assert_eq!(count(), 2);

    changed.sources.remove(0);
    handle.set_setup(changed);
    sleep(ms(700));
    assert_eq!(count(), 1, "the camera is off");
    // What it sent is still there.
    let saved = handle.save_replay(None).wait().unwrap();
    let files = |folder: &Path| {
        let tracks = Manifest::load(folder).unwrap().tracks;
        let mut files: Vec<_> = tracks.into_iter().map(|t| t.file).collect();
        files.sort_unstable();
        files
    };
    let tone = "Tone/stream audio.flac";
    let all = [tone, "a/camera.mkv", "b/camera.mkv", "c/camera.mkv"];
    assert_eq!(files(&saved.folder), all);
    // Sound that came in the middle is where it was.
    let sound = sound(&saved.folder.join(tone), 0);
    let begin = sound.iter().position(|v| v.abs() > 0.1).unwrap() as f64 / 48_000.0;
    let length = Manifest::load(&saved.folder).unwrap().duration_ms as f64 / 1000.0;
    println!("the tone begins at {begin} of {length}");
    assert!((sound.len() as f64 / 48_000.0 - length).abs() < 0.12);
    assert!((length - begin - 2.2).abs() < 0.4);
    assert!(duration(&probe(&saved.folder.join("a/camera.mkv"))) > 2.0);
    sleep(ms(10_000));
    let saved = handle.save_replay(None).wait().unwrap();
    assert_eq!(files(&saved.folder), [tone, "c/camera.mkv"]);
    assert_eq!(failures(&events), []);
}

#[test]
#[ignore = "runs ffmpeg"]
fn a_new_format_of_the_scene_is_used() {
    let studio = studio(RecordingSetup::default(), |_| {});
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    let set = |side: u32, fps: u32| {
        let mut scenes = flash_scene();
        scenes.scenes[0].canvas = CanvasSize::new(side, side);
        scenes.scenes[0].fps = FrameRate::whole(fps);
        handle.set_scenes(scenes).unwrap();
    };
    let format = |saved: SavedRecording| {
        let info = probe(&saved.program.unwrap());
        let video = &info["streams"][0];
        let number = |key: &str| video[key].as_u64().unwrap();
        let rate = video["r_frame_rate"].as_str().unwrap().to_owned();
        (number("width"), number("height"), rate)
    };
    let deferred = |events: &flume::Receiver<RecorderEvent>| {
        let deferred = |e: &RecorderEvent| matches!(e, RecorderEvent::FormatDeferred { .. });
        events.try_iter().filter(deferred).count()
    };
    handle.start_replay().wait().unwrap();
    sleep(ms(500));
    set(640, 60);
    // At once: the recorder may not have looked at the scene yet.
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(2500));
    assert_eq!(deferred(&events), 0);
    let replay = handle.save_replay(None).wait().unwrap();
    assert_eq!(format(replay), (640, 640, "60/1".into()));
    // Now it has to wait for the end.
    set(320, 30);
    sleep(ms(1500));
    assert_eq!(deferred(&events), 1);
    assert_eq!(
        format(handle.stop().wait().unwrap()),
        (640, 640, "60/1".into())
    );
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(2500));
    let replay = handle.save_replay(None).wait().unwrap();
    assert_eq!(format(replay), (320, 320, "30/1".into()));
    assert_eq!(
        format(handle.stop().wait().unwrap()),
        (320, 320, "30/1".into())
    );
}

/// The recorder's thread waits up to 1.5 s for a source while something else is asked for.
#[test]
#[ignore = "runs ffmpeg"]
fn marks_and_pauses_are_taken_when_asked_for() {
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![beep()],
        sources: vec![camera("slow")],
        ..RecordingSetup::default()
    };
    let studio = studio_with(Cameras::default(), setup, |settings| {
        settings.replay_sources = true;
    });
    let handle = studio.recorder.handle();
    handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(1000));
    let before = handle.state().elapsed;
    let replay = handle.start_replay();
    let mark = handle.mark(None);
    let pause = handle.pause();
    sleep(ms(300));
    let resume = handle.resume();
    let stop = {
        sleep(ms(300));
        handle.stop()
    };
    assert!(
        replay.wait_timeout(ms(0)).is_none(),
        "the thread was not busy"
    );
    let mark = mark.wait().unwrap();
    pause.wait().unwrap();
    resume.wait().unwrap();
    let saved = stop.wait().unwrap();
    assert!(mark < before + ms(700), "{mark:?} {before:?}");
    let length = Manifest::load(&saved.folder).unwrap().duration_ms;
    let after = Duration::from_millis(length) - mark;
    println!("mark at {mark:?}, {after:?} before the end");
    assert!(after > ms(250) && after < ms(400), "{after:?}");
    let file = saved.program.unwrap();
    assert!((duration(&probe(&file)) - length as f64 / 1000.0).abs() < 0.05);
}

#[test]
#[ignore = "runs ffmpeg"]
fn the_speed_is_one_when_nothing_is_behind() {
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![beep()],
        sources: vec![],
        ..RecordingSetup::default()
    };
    let studio = studio(setup, |_| {});
    let handle = studio.recorder.handle();
    handle.start(StartOptions::default()).wait().unwrap();
    let speeds = |seconds| -> Vec<f32> {
        let read = |_| {
            sleep(ms(500));
            handle.state().encoder_speed
        };
        (0..seconds * 2).filter_map(read).collect()
    };
    let start = speeds(4);
    handle.pause().wait().unwrap();
    sleep(ms(4000));
    handle.resume().wait().unwrap();
    let later = speeds(3);
    println!("{start:?} {later:?}");
    assert!(start.len() >= 4 && later.len() >= 5);
    assert!(start.iter().chain(&later).all(|speed| *speed > 0.9));
    handle.stop().wait().unwrap();
}

/// Two choices of sound that differ in everything, in a recording and a replay at the same time.
#[test]
#[ignore = "runs ffmpeg"]
fn all_files_have_the_sound_that_is_set() {
    let kinds = [
        (
            (AudioCodec::Opus, AudioFileFormat::Wav, BitDepth::Bits24),
            ("opus", "48000"),
            ("wav", "pcm_s24le", "44100"),
        ),
        (
            (AudioCodec::Flac, AudioFileFormat::M4a, BitDepth::Bits16),
            ("flac", "44100"),
            ("m4a", "aac", "44100"),
        ),
    ];
    for ((codec, format, depth), video, (extension, coded, rate)) in kinds {
        let studio = studio(
            RecordingSetup {
                call: CallRule::NOBODY,
                audio: vec![beep()],
                sources: vec![
                    IsoSource::video("Screen", flash()).with_audio("test:beep"),
                    IsoSource::audio("Beep", "test:beep", SourceKind::AppAudio),
                    IsoSource::audio("Voice", "test:beep", SourceKind::Microphone),
                ],
                ..RecordingSetup::default()
            },
            |settings| {
                settings.container = Container::Mp4;
                settings.encoder = EncoderPreference::Software;
                settings.audio_codec = codec;
                settings.audio_files = format;
                settings.audio_bits = depth;
                settings.audio_file_bits = depth;
                settings.audio_rate = SampleRate::Hz44100;
                settings.record_sources = true;
                settings.replay_sources = true;
            },
        );
        let handle = studio.recorder.handle();
        handle.start_replay().wait().unwrap();
        sleep(ms(2500));
        handle.start(StartOptions::default()).wait().unwrap();
        sleep(ms(3500));
        let replay = handle.save_replay(None).wait().unwrap();
        let recording = handle.stop().wait().unwrap();
        for saved in [replay, recording] {
            let sound_of = |file: &Path| {
                let (codec, rate, _) = sound_of(file);
                (codec, rate)
            };
            let own = |(codec, rate): (&str, &str)| (codec.to_owned(), rate.to_owned());
            let program = saved.program.unwrap();
            assert_eq!(program.extension().unwrap(), "mp4");
            assert_eq!(sound_of(&program), own(video));
            let screen = saved.folder.join("Screen/stream.mkv");
            assert_eq!(sound_of(&screen), own(video));
            let seen = flashes(&program);
            assert_in_sync(&seen, &beeps(&program, 0), 2);
            assert_in_sync(&seen, &beeps(&screen, 0), 2);
            let manifest = Manifest::load(&saved.folder).unwrap();
            let files: Vec<_> = manifest.tracks.iter().map(|track| &track.file).collect();
            let alone = format!("Beep/stream audio.{extension}");
            assert!(files.contains(&&alone), "{files:?}");
            let alone = saved.folder.join(alone);
            assert_eq!(sound_of(&alone), own((coded, rate)));
            assert_in_sync(&seen, &beeps(&alone, 0), 2);
        }
    }
}

/// Everything that would be FLAC on the way is WAV instead.
#[cfg(unix)]
#[test]
#[ignore = "runs ffmpeg"]
fn an_ffmpeg_without_flac_records_and_replays_sound() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("ffmpeg");
    let script = "#!/bin/sh\ncase \" $* \" in\n\
                  *\" -encoders \"*) ffmpeg \"$@\" | grep -v ' flac '; exit 0 ;;\n\
                  *\" -c:a flac \"*) echo 'Unknown encoder flac' >&2; exit 1 ;;\nesac\n\
                  exec ffmpeg \"$@\"\n";
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
    let setup = RecordingSetup {
        call: CallRule::NOBODY,
        audio: vec![],
        sources: vec![
            IsoSource::audio("Beep", "test:beep", SourceKind::AppAudio),
            camera("slow").with_audio("test:beep"),
        ],
        ..RecordingSetup::default()
    };
    let studio = studio_with(Cameras::default(), setup, |settings| {
        settings.ffmpeg_path = program.display().to_string();
        settings.record_program = false;
        settings.record_sources = true;
        settings.replay_sources = true;
    });
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    handle.start_replay().wait().unwrap();
    handle.start(StartOptions::default()).wait().unwrap();
    // The camera is waited for at first.
    sleep(ms(7500));
    let replay = handle.save_replay(None).wait().unwrap();
    let saved = handle.stop().wait().unwrap();
    assert_eq!(failures(&events), []);
    for folder in [saved.folder, replay.folder] {
        let manifest = Manifest::load(&folder).unwrap();
        let mut files: Vec<_> = manifest.tracks.iter().map(|t| &*t.file).collect();
        files.sort_unstable();
        assert_eq!(files, ["Beep/stream audio.wav", "slow/camera.wav"]);
        let [beep, slow] = [0, 1].map(|n| folder.join(files[n]));
        assert_eq!(sound_of(&beep).0, "pcm_s16le");
        assert_eq!(sound_of(&slow).0, "pcm_s16le");
        assert_in_sync(&beeps(&beep, 0), &beeps(&slow, 0), 4);
    }
}

/// A screen that is sent again and again, 60 times a second, as some systems do. On "still" nothing ever
/// happens. "late" gets brighter once, four seconds after it was opened.
struct StillScreens;

impl SourceProvider for StillScreens {
    fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError> {
        let changes = *spec == screen("late");
        let (tx, rx) = video_channel();
        std::thread::spawn(move || {
            let begun = Instant::now();
            loop {
                let value = match changes && begun.elapsed() > ms(4000) {
                    true => 200,
                    false => 20,
                };
                let now = MediaClock::now();
                let data = vec![value; 640 * 360 * 4];
                let frame = VideoFrame::packed(640, 360, PixelFormat::Bgra8, data, now).unwrap();
                if tx.send(frame).is_err() {
                    return;
                }
                sleep(ms(16));
            }
        });
        Ok(VideoStream::new(rx))
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        Err(SourceError::NotFound(id.to_string()))
    }
}

fn screen(id: &str) -> SourceSpec {
    SourceSpec::Display { id: id.into() }
}

/// A flash with its beep, twice, one with and one without all of its frames; and two screens.
fn skipping(change: impl FnOnce(&mut RecorderSettings)) -> Studio {
    let other_flash = SourceSpec::TestPattern {
        pattern: TestPattern::Flash,
        width: 640,
        height: 360,
        fps: FrameRate::FPS_60,
    };
    let mut setup = RecordingSetup {
        mode: RecorderMode::Split,
        split: SplitSetup {
            sources: vec![
                IsoSource::video("All", flash()).with_audio("test:beep"),
                IsoSource::video("Few", other_flash.clone()).with_audio("test:beep"),
                IsoSource::video("Still", screen("still")),
                IsoSource::video("Late", screen("late")),
            ],
            fps: FrameRate::FPS_30,
            ..SplitSetup::default()
        },
        ..RecordingSetup::default()
    };
    for source in [other_flash, screen("still"), screen("late")] {
        setup.set_skips_unchanged(&source, true);
    }
    studio_with(StillScreens, setup, change)
}

/// When the key frames of a video are.
fn key_times(file: &Path) -> Vec<f64> {
    let args = "-v error -select_streams v:0 -show_entries packet=pts_time,flags -of csv=p=0";
    let args: Vec<_> = args.split(' ').collect();
    let text = String::from_utf8(run("ffprobe", &args, file)).unwrap();
    let keys = text.lines().filter_map(|line| line.split_once(",K"));
    keys.map(|(time, _)| time.parse().unwrap()).collect()
}

/// Every codec with the best encoder and with the processor.
#[test]
#[ignore = "runs ffmpeg"]
fn frames_that_change_nothing_are_left_out() {
    for (codec, encoder) in VideoCodec::ALL.into_iter().flat_map(|codec| {
        [EncoderPreference::Software, EncoderPreference::Auto].map(|e| (codec, e))
    }) {
        let studio = skipping(|settings| {
            settings.codec = codec;
            settings.encoder = encoder;
        });
        let handle = studio.recorder.handle();
        let events = handle.subscribe();
        handle.start(StartOptions::default()).wait().unwrap();
        sleep(ms(5300));
        handle.pause().wait().unwrap();
        sleep(ms(1300));
        handle.resume().wait().unwrap();
        sleep(ms(6300));
        let state = handle.state();
        println!("{codec} {encoder:?}: {:?}", state.encoder);
        let saved = handle.stop().wait().unwrap();
        assert_eq!(failures(&events), []);

        let track = |name: &str| {
            let tracks = state.tracks.iter();
            let frames = tracks
                .filter(|t| t.name == name)
                .find_map(|t| t.frames)
                .unwrap();
            println!("{name}: {frames:?}");
            frames
        };
        assert_eq!(track("All").unchanged, 0);
        let few = track("Few");
        assert!(
            few.unchanged * 2 > few.composed && few.lost() == 0,
            "{few:?}"
        );
        assert!(
            few.measured.unwrap() > 27.0 && few.shortfall.is_none(),
            "{few:?}"
        );

        let manifest = Manifest::load(&saved.folder).unwrap();
        let file = |name: &str| saved.folder.join(name).join("stream.mkv");
        for track in &manifest.tracks {
            assert_eq!(track.fps, Some(FrameRate::FPS_30));
            assert_eq!(track.skips_unchanged, track.label != "All", "{track:?}");
        }
        let all = times(&file("All"), "v:0");
        let end = all.last().unwrap() + FRAME;
        assert!((end - manifest.duration_ms as f64 / 1000.0).abs() < 0.05);
        for (name, most) in [("Few", 60), ("Still", 9), ("Late", 10)] {
            let times = times(&file(name), "v:0");
            println!(
                "{name}: {} of {} frames, {times:.2?}",
                times.len(),
                all.len()
            );
            println!("  keys {:.2?}", key_times(&file(name)));
            assert!(times.len() <= most, "{name}: {}", times.len());
            assert!(
                times
                    .windows(2)
                    .all(|pair| pair[1] - pair[0] < 2.05 && pair[1] > pair[0])
            );
            assert!(
                times
                    .iter()
                    .all(|t| (t / FRAME - (t / FRAME).round()).abs() < 0.06)
            );
            assert!(
                (times.last().unwrap() + FRAME - end).abs() < 0.04,
                "it ends too early"
            );
            assert!((duration(&probe(&file(name))) - end).abs() < 0.1);
            assert!(disorder(&file(name)) < 2.6, "sound far from its pictures");
            let keys = key_times(&file(name));
            assert!(keys.len() >= 2 && keys.windows(2).all(|pair| pair[1] - pair[0] < 10.05));
        }
        assert_eq!(
            key_times(&file("Still")).len(),
            2,
            "still pictures cost nothing"
        );
        assert_in_sync(&flashes(&file("Few")), &beeps(&file("Few"), 0), 6);
        assert_in_sync(&flashes(&file("Few")), &flashes(&file("All")), 6);
        assert_eq!(flashes(&file("Late")).len(), 1);
    }
}

#[test]
#[ignore = "runs ffmpeg"]
fn a_replay_of_a_still_screen_reaches_up_to_now() {
    let studio = skipping(|settings| settings.replay_seconds = 5);
    let handle = studio.recorder.handle();
    handle.start_replay().wait().unwrap();
    // The second one begins in the middle of a still stretch as well.
    for wait in [7300, 3700] {
        sleep(ms(wait));
        let begun = Instant::now();
        let saved = handle.save_replay(None).wait().unwrap();
        let took = begun.elapsed();
        let manifest = Manifest::load(&saved.folder).unwrap();
        println!("{} ms, saved after {took:?}", manifest.duration_ms);
        assert!(took < ms(2500), "{took:?}");
        let end = manifest.duration_ms as f64 / 1000.0;
        for name in ["All", "Few", "Still", "Late"] {
            let file = saved.folder.join(name).join("stream.mkv");
            let (times, keys) = (times(&file, "v:0"), key_times(&file));
            println!(
                "{name}: {} frames, {times:.2?}, keys {keys:.2?}",
                times.len()
            );
            assert!(times[0] < 0.01, "{name} begins at {}", times[0]);
            assert!(
                (times.last().unwrap() - end).abs() < 0.12,
                "{name} ends early"
            );
            assert!(keys.windows(2).all(|pair| pair[1] - pair[0] < 2.05));
        }
        let few = saved.folder.join("Few/stream.mkv");
        assert_in_sync(&flashes(&few), &beeps(&few, 0), 3);
        let folder = studio.dir.path();
        assert!(saved.folder.starts_with(folder));
    }
}
