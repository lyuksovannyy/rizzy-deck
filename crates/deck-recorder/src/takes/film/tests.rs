use super::*;
use crate::encoder::{EncoderCatalog, EncoderPreference, Quality};
use crate::ffmpeg::Ffmpeg;
use crate::settings::RecorderSettings;
use crate::takes::fake::{
    FakeFilm, FakeMedia, FakeWriter, picture_number, picture_of, sample_at, take,
};
use crate::takes::media::{PictureAsk, PictureInfo, SoundAsk, SoundInput};
use crate::takes::{FfmpegMedia, FfmpegWriter, MarkLayer, SOUND_RATE};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const SECOND: Duration = Duration::from_secs(1);

fn settings() -> FileSettings {
    FileSettings::from(&RecorderSettings {
        encoder: EncoderPreference::Software,
        quality: Quality::Best,
        ..RecorderSettings::default()
    })
}

struct Desk {
    folder: tempfile::TempDir,
    media: FakeMedia,
    writer: FakeWriter,
    job: FilmSave,
}

impl Desk {
    fn new(take: Take) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let recording = folder.path().join("recording");
        std::fs::create_dir(&recording).unwrap();
        let media = FakeMedia::of(&take);
        let rate = film_rate(&take, &take.shown_tiles(&TakeView::default()));
        Self {
            writer: FakeWriter::new(&media),
            media,
            job: FilmSave {
                store: TakeStore::open(&recording, false).store,
                take: Arc::new(take),
                edit: Arc::default(),
                view: TakeView::default(),
                usual: (LayoutMode::Grid, None),
                format: FilmFormat::Mp4,
                rate,
                settings: settings(),
            },
            folder,
        }
    }

    fn save(&self, name: &str) -> Result<SaveEnd, RecorderError> {
        self.save_in(self.folder.path(), name)
    }

    fn save_in(&self, folder: &Path, name: &str) -> Result<SaveEnd, RecorderError> {
        let media: Arc<dyn Media> = Arc::new(self.media.clone());
        let to = (folder, name);
        let halt = Halt::default();
        save_film(&media, &self.writer, &self.job, to, &halt, &mut |_| {})
    }

    fn film(&self) -> FakeFilm {
        self.save("a").unwrap();
        self.writer.films().pop().unwrap().0
    }

    fn edit(&mut self, change: impl FnOnce(&mut Edit)) {
        change(Arc::make_mut(&mut self.job.edit));
    }
}

#[test]
fn every_step_has_a_picture_and_the_sound_is_as_long() {
    let mut desk = Desk::new(take(&[(640, 360)], 1));
    desk.edit(|edit| (edit.start_ms, edit.end_ms) = (1000, Some(3500)));
    let film = desk.film();
    assert_eq!(film.shape.pictures, Some((CanvasSize::new(640, 360), 150)));
    assert_eq!(film.shape.length, Duration::from_millis(2500));
    let wanted = (0..150_u16).map(|n| (FrameRate::FPS_60.time_of(n.into()), Some(60 + n)));
    assert!(film.pictures.iter().copied().eq(wanted));
    assert_eq!(film.sound.len(), 2 * 120_000);
    for frame in [0, 1, 47_999, 48_000, 119_999] {
        let wanted = sample_at(48_000 + frame as u64);
        assert!((film.sound[2 * frame] - wanted).abs() < 1e-4, "{frame}");
    }
    assert!(desk.folder.path().join("a.mp4").exists());
    assert_eq!(desk.media.open_streams(), 0);
    // At another rate it is as long, and shows the same at the same time.
    desk.job.rate = FrameRate::FPS_30;
    let film = desk.film();
    let numbers = film.pictures.iter().map(|(_, number)| number.unwrap());
    assert!(numbers.eq((60..210).step_by(2)));
}

#[test]
fn what_ends_early_or_begins_late_is_filled_in() {
    // The first stands still after two seconds, and the other one comes after one.
    let take = take(&[(640, 360), (640, 360)], 1);
    let mut desk = Desk::new(take);
    desk.media
        .change(&desk.job.take.tiles[0].parts[0].file.clone(), |file| {
            file.end = 2 * SECOND
        });
    Arc::make_mut(&mut desk.job.take).tiles[1].parts[0].file_start = SECOND;
    desk.media
        .change(&desk.job.take.tiles[1].parts[0].file.clone(), |file| {
            file.start = SECOND
        });
    desk.edit(|edit| edit.end_ms = Some(4000));
    let film = desk.film();
    let (size, count) = film.shape.pictures.unwrap();
    assert_eq!(count, 240);
    assert_eq!(size.width * 9, size.height * 16);
    // Side by side in a grid, each in the size it has.
    let last = film.last.unwrap();
    let half = |left: u32| {
        let x = left.next_multiple_of(2) as usize;
        let (width, height) = (size.width as usize / 2 - 20, last.height() as usize);
        let rows = last.rows(0).skip(height / 4).step_by(height / 8);
        let is_white = move |row: &[u8]| {
            let at = |n: usize| row[x + (2 * n + 1) * width / 8] > 127;
            [at(0), at(1), at(2), at(3)]
        };
        rows.take(4).map(is_white).collect::<Vec<_>>()
    };
    assert_ne!(
        half(6),
        half(size.width / 2 + 10),
        "each is another picture"
    );
    assert_eq!(film.sound.len(), 2 * 4 * 48_000);
    assert_eq!(film.pictures.len(), 240);
}

#[test]
fn it_is_what_is_shown_and_heard() {
    let mut desk = Desk::new(take(&[(640, 360), (1280, 720)], 2));
    desk.edit(|edit| edit.end_ms = Some(1000));
    let (screens, sounds) = {
        let take = &desk.job.take;
        let ids = |n: usize| take.tiles[n].id.clone();
        (
            [ids(0), ids(1)],
            take.sounds
                .iter()
                .map(|it| it.id.clone())
                .collect::<Vec<_>>(),
        )
    };
    let both = desk.film();
    assert!(both.shape.pictures.unwrap().0.width >= 1280);
    let loud = both.sound[2 * 24_000];
    desk.job
        .view
        .change_track(&screens[0], |track| track.is_shown = Some(false));
    desk.job
        .view
        .change_track(&sounds[0], |track| track.is_muted = true);
    let one = desk.film();
    assert_eq!(one.shape.pictures.unwrap().0, CanvasSize::new(1280, 720));
    assert_eq!(one.pictures[10].1, Some(10));
    assert!((one.sound[2 * 24_000] - loud / 2.0).abs() < 1e-3);
    // What is left out by the edit is not there either.
    desk.edit(|edit| edit.change_track(&screens[1], |track| track.is_left_out = true));
    assert!(matches!(desk.save("b"), Err(RecorderError::NothingToSave)));
    // But the sound alone is.
    desk.job.format = FilmFormat::Sound(AudioFileFormat::Flac);
    desk.save("b").unwrap();
    let (film, _) = desk.writer.films().pop().unwrap();
    assert!(film.shape.pictures.is_none() && film.pictures.is_empty());
    assert_eq!(film.sound.len(), 2 * 48_000);
    desk.job
        .view
        .change_track(&sounds[1], |track| track.is_muted = true);
    assert!(matches!(desk.save("c"), Err(RecorderError::NothingToSave)));
}

#[test]
fn changes_and_marks_are_in_it() {
    let mut desk = Desk::new(take(&[(640, 360)], 0));
    let tile = desk.job.take.tiles[0].id.clone();
    desk.edit(|edit| {
        edit.end_ms = Some(500);
        edit.change_track(&tile, |track| {
            track.crop.right = 0.5;
            track.turn_by(1);
        });
        let line = crate::drawing::Mark {
            shape: crate::drawing::Shape::Line((0.0, 180.0), (640.0, 180.0)),
            color: Rgb::new(255, 255, 255),
            width: 20.0,
            fill: None,
        };
        edit.marks = vec![MarkLayer::new(&tile, (640, 360), line)];
    });
    let film = desk.film();
    assert_eq!(film.shape.pictures.unwrap().0, CanvasSize::new(360, 320));
    assert!(!film.shape.has_sound);
    let last = film.last.unwrap();
    assert!(
        last.rows(0).all(|row| row[180] > 225),
        "a line from the top to the bottom"
    );
}

#[test]
fn the_recording_is_left_alone() {
    let desk = Desk::new(take(&[(64, 48)], 0));
    let recording = desk.folder.path().join("recording");
    let inside = desk.save_in(&recording, "a");
    assert!(matches!(inside, Err(RecorderError::InsideRecording)));
    // What fails leaves nothing.
    let to = desk.folder.path().join("a.mp4");
    std::fs::write(&to, "mine").unwrap();
    desk.writer.fail_at(1);
    assert!(desk.save("a").is_err());
    desk.writer.repair();
    desk.writer.write_wrong();
    assert!(matches!(desk.save("a"), Err(RecorderError::BadFile { .. })));
    let there = std::fs::read_dir(desk.folder.path()).unwrap();
    assert_eq!(there.count(), 2, "the recording and what was there");
    desk.writer.repair();
    // Nor is anything written over.
    let SaveEnd::Saved(saved) = desk.save("a").unwrap() else {
        panic!("it was not stopped");
    };
    assert_eq!(saved.files, [desk.folder.path().join("a (2).mp4")]);
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "mine");
    assert_eq!(std::fs::read_dir(recording).unwrap().count(), 0);
}

#[test]
fn a_rate_that_every_program_knows() {
    let rate = |fps: Option<FrameRate>| {
        let mut take = take(&[(64, 48), (64, 48)], 0);
        for tile in &mut take.tiles {
            tile.parts[0].picture.as_mut().unwrap().fps = Some(FrameRate::whole(25));
        }
        take.tiles[1].parts[0].picture.as_mut().unwrap().fps = fps;
        film_rate(&take, &[0, 1])
    };
    let new = |num, den| FrameRate::new(num, den);
    assert_eq!(rate(new(60, 1)), FrameRate::FPS_60);
    assert_eq!(
        rate(new(24, 1)),
        FrameRate::whole(25),
        "that of the other one"
    );
    assert_eq!(rate(new(30_000, 1001)), new(30_000, 1001).unwrap());
    assert_eq!(rate(new(5711, 100)), new(60_000, 1001).unwrap());
    assert_eq!(rate(new(165, 1)), FrameRate::whole(240));
    assert_eq!(rate(new(1000, 1)), FrameRate::whole(240));
    assert_eq!(rate(None), FrameRate::FPS_60);
    let mut slow = take(&[(64, 48)], 0);
    slow.tiles[0].parts[0].picture.as_mut().unwrap().fps = new(7, 1);
    assert_eq!(film_rate(&slow, &[0]), FrameRate::FPS_30);
}

#[test]
fn only_what_can_be_written_is_offered() {
    let some = FilmSupport {
        codecs: vec![VideoCodec::Av1],
        sounds: vec![AudioFileFormat::Wav, AudioFileFormat::Mp3],
    };
    // Nothing that a MOV can hold.
    assert_eq!(some.formats(true), [FilmFormat::Mp4, FilmFormat::Mkv]);
    let sounds = [AudioFileFormat::Mp3, AudioFileFormat::Wav].map(FilmFormat::Sound);
    assert_eq!(some.formats(false), sounds);
    assert_eq!(some.codecs_of(FilmFormat::Mp4), [VideoCodec::Av1]);
    assert!(some.codecs_of(FilmFormat::Mov).is_empty());
    assert!(FilmSupport::default().formats(true).is_empty());
}

#[test]
fn a_format_only_offers_what_it_can_hold() {
    assert_eq!(
        FilmFormat::Mov.codecs(),
        [VideoCodec::H264, VideoCodec::Hevc]
    );
    assert_eq!(FilmFormat::Mp4.codecs(), VideoCodec::ALL);
    assert_eq!(
        FilmFormat::Mov.sound_codec(AudioCodec::Flac),
        AudioCodec::Aac
    );
    assert_eq!(
        FilmFormat::Mkv.sound_codec(AudioCodec::Flac),
        AudioCodec::Flac
    );
    for format in FilmFormat::FILMS.into_iter().chain(FilmFormat::SOUNDS) {
        let text = serde_json::to_string(&format).unwrap();
        assert_eq!(serde_json::from_str::<FilmFormat>(&text).unwrap(), format);
        assert_eq!(format.is_sound(), format.codecs().is_empty());
    }
}

// With ffmpeg

/// Pictures that say their number, only those of 60 per second whose number is in `kept`, and a click at every full
/// second. The file claims 60 per second.
fn uneven(media: &FfmpegMedia, file: &Path, kept: &str) {
    let mut command = media.ffmpeg().command();
    command.args("-f rawvideo -pix_fmt nv12 -s 64x48 -r 60 -i pipe:0".split(' '));
    command.args(["-f", "lavfi", "-i"]);
    command.arg("aevalsrc=exprs='0.5*sin(2*PI*1000*t)*lt(mod(t,1),0.02)':s=48000:d=10");
    command.arg("-vf").arg(format!("select='{kept}'"));
    command.args("-fps_mode passthrough -c:v libx264 -crf 10 -bf 3 -g 120".split(' '));
    command.args(["-c:a", "flac"]).arg(file);
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    for number in 0..600 {
        pipe.write_all(picture_of(number, 64, 48).data()).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success());
}

/// What ffprobe says, one value per line.
fn ffprobe(media: &FfmpegMedia, file: &Path, args: &str) -> Vec<String> {
    let program = media.ffmpeg().command().get_program().to_owned();
    let program = PathBuf::from(program).with_file_name("ffprobe");
    let mut command = Command::new(program);
    command.args(["-v", "error", "-of", "csv=p=0"]);
    let out = command.args(args.split(' ')).arg(file).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines()
        .map(|line| line.trim_end_matches(',').to_owned())
        .collect()
}

#[test]
#[ignore = "needs ffmpeg and ffprobe; private: only files it makes itself"]
fn uneven_files_become_an_even_one() {
    let folder = tempfile::tempdir().unwrap();
    let ffmpeg = Ffmpeg::locate(None).unwrap();
    let writer = FfmpegWriter::new(EncoderCatalog::new(ffmpeg.clone()));
    let media = FfmpegMedia::new(ffmpeg);
    let recording = folder.path().join("recording");
    std::fs::create_dir(&recording).unwrap();
    // One moves for a second, jumps at 3, stands still for more than two seconds, and has nothing new from 6 on. The
    // other has a fifth of its pictures.
    let first = recording.join("a.mkv");
    uneven(&media, &first, "lt(n,60)+eq(n,180)+between(n,330,360)");
    let second = recording.join("b.mkv");
    uneven(&media, &second, "not(mod(n,5))");
    let mut take = take(&[(64, 48), (64, 48)], 1);
    take.folder.clone_from(&recording);
    for (tile, (file, fps)) in take
        .tiles
        .iter_mut()
        .zip([(&first, FrameRate::FPS_60), (&second, FrameRate::whole(12))])
    {
        tile.bytes = 1000;
        tile.parts[0].file.clone_from(file);
        tile.parts[0].picture = Some(PictureInfo {
            width: 64,
            height: 48,
            fps: Some(fps),
        });
    }
    take.sounds[0].parts[0].file.clone_from(&first);
    let mut view = TakeView::default();
    let shown: Arc<dyn Media> = Arc::new(media.clone());
    let numbers = |file: &Path, size: CanvasSize, rate: FrameRate| {
        let ask = PictureAsk {
            file: file.to_owned(),
            file_start: Duration::ZERO,
            origin: Duration::ZERO,
            at: Duration::ZERO,
            rate,
            size,
            use_hardware: false,
        };
        let mut pictures = media.pictures(&ask).unwrap();
        let mut all = Vec::new();
        while let Some(picture) = pictures.next().unwrap() {
            all.push(picture_number(&picture));
        }
        all
    };
    // Which picture is on at a step of 60 per second.
    let on = |n: u16| match n {
        0..60 => n,
        60..180 => 59,
        180..330 => 180,
        330..=360 => n,
        _ => 360,
    };
    for (format, alone) in [
        (FilmFormat::Mp4, true),
        (FilmFormat::Mov, false),
        (FilmFormat::Mkv, true),
    ] {
        view.change_track(&take.tiles[1].id, |track| {
            track.is_shown = alone.then_some(false);
        });
        for (rate, trim) in [
            (FrameRate::FPS_60, 0),
            (FrameRate::whole(25), 0),
            (FrameRate::FPS_30, 1500),
        ] {
            let edit = Edit {
                start_ms: trim,
                ..Edit::default()
            };
            let job = FilmSave {
                store: TakeStore::open(&recording, true).store,
                take: Arc::new(take.clone()),
                edit: Arc::new(edit),
                view: view.clone(),
                usual: (LayoutMode::SideBySide, None),
                format,
                rate,
                settings: settings(),
            };
            let place = (folder.path(), "out");
            let halt = Halt::default();
            let end = save_film(&shown, &writer, &job, place, &halt, &mut |_| {}).unwrap();
            let SaveEnd::Saved(Saved { files, damage, .. }) = end else {
                panic!("it was not stopped");
            };
            assert_eq!(damage, None);
            let to = files[0].clone();
            let length = 10.0 - trim as f64 / 1000.0;
            let count = (length * rate.as_f64()).round() as usize;
            let what = format!("{} at {rate} from {trim}", format.name());

            let stream = ffprobe(
                &media,
                &to,
                "-select_streams v:0 -count_packets -show_entries \
                 stream=pix_fmt,r_frame_rate,avg_frame_rate,start_time,nb_read_packets",
            );
            let facts: Vec<&str> = stream[0].split(',').collect();
            let fps = format!("{}/{}", rate.num(), rate.den());
            assert_eq!(facts[0], "yuv420p", "{what}");
            assert_eq!(facts[1..3], [&*fps, &*fps], "{what}: {stream:?}");
            assert!(
                facts[3].parse::<f64>().unwrap().abs() < 0.001,
                "{what}: {stream:?}"
            );
            assert_eq!(facts[4], count.to_string(), "{what}");
            let sound = ffprobe(
                &media,
                &to,
                "-select_streams a:0 -show_entries stream=start_time",
            );
            assert!(
                sound[0].parse::<f64>().unwrap().abs() < 0.03,
                "{what}: {sound:?}"
            );
            let whole = ffprobe(&media, &to, "-show_entries format=start_time,duration");
            let whole: Vec<f64> = whole[0].split(',').map(|it| it.parse().unwrap()).collect();
            assert!(
                whole[0].abs() < 0.03 && (whole[1] - length).abs() < 0.05,
                "{what}: {whole:?}"
            );

            // Every picture is one step after the one before, and there are enough to begin at.
            let packets = ffprobe(
                &media,
                &to,
                "-select_streams v:0 -show_entries packet=pts_time,flags",
            );
            let mut times = Vec::new();
            let mut keys = Vec::new();
            for packet in &packets {
                let (time, flags) = packet.split_once(',').unwrap();
                let time: f64 = time.parse().unwrap();
                times.push(time);
                if flags.starts_with('K') {
                    keys.push(time);
                }
            }
            times.sort_by(f64::total_cmp);
            for (n, time) in times.iter().enumerate() {
                let wanted = n as f64 / rate.as_f64();
                // Matroska counts in milliseconds.
                assert!((time - wanted).abs() < 0.0011, "{what}: {n} at {time}");
            }
            assert_eq!(keys[0], times[0]);
            assert!(
                keys.windows(2).all(|two| two[1] - two[0] < 2.001),
                "{what}: {keys:?}"
            );
            if format != FilmFormat::Mkv {
                let bytes = std::fs::read(&to).unwrap();
                let place = |name: &[u8]| bytes.windows(4).position(|it| it == name).unwrap();
                assert!(
                    place(b"moov") < place(b"mdat"),
                    "{what}: the index is behind"
                );
            }

            if alone {
                let found = numbers(&to, CanvasSize::new(64, 48), rate);
                for (n, found) in found.iter().take(count).enumerate() {
                    let at = trim as f64 / 1000.0 + n as f64 / rate.as_f64();
                    let step = (at * 60.0 + 0.001).floor() as u16;
                    assert_eq!(*found, Some(on(step)), "{what}: at {at}");
                }
            }
            // The clicks are where they were.
            let ask = SoundAsk {
                at: Duration::ZERO,
                sounds: vec![SoundInput {
                    file: to.clone(),
                    stream: 0,
                    file_start: Duration::ZERO,
                    origin: Duration::ZERO,
                }],
            };
            let mut samples = vec![0.0; 2 * (length * f64::from(SOUND_RATE)) as usize];
            media.sounds(&ask).unwrap().read(&mut samples).unwrap();
            let click = (1..=8).map(|n| n as f64 - (trim as f64 / 1000.0).fract());
            for click in click {
                let from = 2 * ((click - 0.2) * f64::from(SOUND_RATE)) as usize;
                let found = samples[from..]
                    .iter()
                    .position(|it| it.abs() > 0.1)
                    .unwrap();
                let found = (from + found) as f64 / 2.0 / f64::from(SOUND_RATE);
                assert!(
                    (found - click).abs() < 0.003,
                    "{what}: {found}, not {click}"
                );
            }
        }
    }
}
