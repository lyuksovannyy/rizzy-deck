//! Records from test sources with the ffmpeg of this computer and checks the files with ffprobe.
//!
//! `cargo test -p deck-recorder --test end_to_end -- --ignored`

use deck_core::media::{
    AudioChunk, AudioFormat, MediaClock, PixelFormat, SourceId, SourceKind, VideoFrame,
    audio_channel, video_channel,
};
use deck_core::paths::Paths;
use deck_recorder::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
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
    let dir = tempfile::tempdir().unwrap();
    let mut settings = RecorderSettings {
        output_dir: dir.path().join("out").display().to_string(),
        encoder: EncoderPreference::Software,
        min_free_gb: 0.1,
        ..RecorderSettings::default()
    };
    change(&mut settings);
    let sources = BuiltinSources::new(LateSources::default());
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
            audio: vec![separate_beep, tone],
            sources: vec![],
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
            audio: vec![beep()],
            sources: vec![],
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

fn replay(storage: ReplayStorage) {
    let studio = studio(
        RecordingSetup {
            audio: vec![beep()],
            sources: vec![
                IsoSource::video("Screen", flash()).with_audio("test:beep"),
                IsoSource::audio("Beep", "test:beep", SourceKind::AppAudio),
            ],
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
            audio: vec![beep()],
            sources: vec![],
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
    assert_eq!(kinds(&info), ["video"]);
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
        audio: vec![beep()],
        sources: vec![],
    };
    let studio = studio(setup, |_| {});
    let handle = studio.recorder.handle();
    let events = handle.subscribe();
    let folder = handle.start(StartOptions::default()).wait().unwrap();
    sleep(ms(4000));
    kill_writer(&folder.join("program.mkv"));
    sleep(ms(4500));
    let saved = handle.stop().wait().unwrap();
    let events: Vec<_> = events.try_iter().collect();
    let replaced = |e: &RecorderEvent| matches!(e, RecorderEvent::EncoderReplaced { .. });
    assert!(events.iter().any(replaced), "{events:?}");

    let manifest = Manifest::load(&saved.folder).unwrap();
    assert!(manifest.complete);
    assert_eq!(manifest.program.unwrap().more_files, ["program_2.mkv"]);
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
