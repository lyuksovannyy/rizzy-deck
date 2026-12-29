use super::*;
use crate::encoder::{EncoderCatalog, EncoderPreference, Quality};
use crate::ffmpeg::Ffmpeg;
use crate::pacing::FrameRate;
use crate::settings::RecorderSettings;
use crate::takes::fake::{FakeFile, FakeMedia, FakeWriter};
use crate::takes::{FfmpegMedia, FfmpegWriter, PictureAsk, SOUND_RATE, SoundAsk, SoundInput};
use std::fs;

const SECOND: Duration = Duration::from_secs(1);

fn settings() -> FileSettings {
    FileSettings::from(&RecorderSettings {
        encoder: EncoderPreference::Software,
        quality: Quality::Best,
        ..RecorderSettings::default()
    })
}

fn job(file: &Path, format: ClipFormat, edit: Edit) -> FileSave {
    FileSave {
        file: file.to_owned(),
        edit: Arc::new(edit),
        format,
        settings: settings(),
        is_for_others: false,
    }
}

fn trimmed(start_ms: u64, end_ms: u64) -> Edit {
    Edit {
        start_ms,
        end_ms: Some(end_ms),
        ..Edit::default()
    }
}

#[test]
fn a_format_follows_from_the_name() {
    let of = |name: &str, has_pictures| ClipFormat::nearest(Path::new(name), has_pictures);
    let films = ["a.mp4", "a.M4V", "a.mkv", "a.webm", "a.mov", "a"];
    let films = films.map(|name| of(name, true).ending());
    assert_eq!(films, ["mp4", "mp4", "mkv", "mkv", "mkv", "mkv"]);
    let songs = ["a.MP3", "a.m4b", "a.oga", "a.opus", "a.aiff", "a.wma"];
    let songs = songs.map(|name| of(name, false).ending());
    assert_eq!(songs, ["mp3", "m4a", "ogg", "opus", "flac", "m4a"]);
    assert!(ClipFormat::Mp4.is_of(Path::new("a.m4v")));
    assert!(!ClipFormat::Mkv.is_of(Path::new("a.webm")));
    for format in ClipFormat::FILMS.into_iter().chain(ClipFormat::SOUNDS) {
        let name = format!("a.{}", format.ending());
        assert!(format.is_of(Path::new(&name)), "{name}");
        let text = serde_json::to_string(&format).unwrap();
        assert_eq!(serde_json::from_str::<ClipFormat>(&text).unwrap(), format);
    }
}

#[test]
fn a_film_is_one_file_with_the_sounds_that_are_not_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("film.mkv"), dir.path().join("new.mkv"));
    fs::write(&from, "a film").unwrap();
    let media = FakeMedia::default();
    let film = FakeFile {
        sounds: 3,
        ..FakeFile::video(640, 360)
    };
    media.add(&from, film);
    let writer = FakeWriter::new(&media);
    let mut edit = trimmed(1000, 4000);
    edit.change_track("file/1", |track| track.is_left_out = true);
    let halt = Halt::default();
    let job = job(&from, ClipFormat::Mkv, edit);
    save_file(&media, &writer, &job, &to, &halt, &mut |_| {}).unwrap();
    let asked = writer.asked();
    let [(ask, _)] = &asked[..] else {
        panic!("{asked:?}");
    };
    let streams: Vec<_> = ask.sounds.iter().map(|sound| sound.stream).collect();
    assert_eq!((streams, ask.way()), (vec![0, 2], Way::Encode));
    assert_eq!(fs::read_to_string(&from).unwrap(), "a film");
    // Everything is left out.
    let song = dir.path().join("song.mp3");
    fs::write(&song, "a song").unwrap();
    media.add(&song, FakeFile::sound());
    let mut edit = Edit::default();
    edit.change_track("file/0", |track| track.is_left_out = true);
    let nothing = super::tests::job(&song, ClipFormat::Sound(AudioFileFormat::Mp3), edit);
    let error = save_file(&media, &writer, &nothing, &to, &halt, &mut |_| {});
    assert!(matches!(error, Err(RecorderError::NothingToSave)));
}

#[test]
fn what_cannot_be_copied_is_encoded() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("film.mov"), dir.path().join("new.mp4"));
    fs::write(&from, "a film").unwrap();
    let media = FakeMedia::default();
    let film = FakeFile {
        sounds: 1,
        ..FakeFile::video(640, 360)
    };
    media.add(&from, film);
    let writer = FakeWriter::new(&media);
    writer.fail_at(1);
    let mut edit = Edit::default();
    edit.change_track("file/0", |track| track.sound.volume_db = 6.0);
    let job = job(&from, ClipFormat::Mp4, edit);
    let halt = Halt::default();
    save_file(&media, &writer, &job, &to, &halt, &mut |_| {}).unwrap();
    let ways: Vec<_> = writer.asked().iter().map(|(ask, _)| ask.way()).collect();
    assert_eq!(ways, [Way::EncodeSounds, Way::Encode]);
}

// With ffmpeg

fn real() -> (FfmpegMedia, FfmpegWriter) {
    let ffmpeg = Ffmpeg::locate(None).unwrap();
    let writer = FfmpegWriter::new(EncoderCatalog::new(ffmpeg.clone()));
    (FfmpegMedia::new(ffmpeg), writer)
}

/// Runs ffmpeg in this folder.
fn make(media: &FfmpegMedia, folder: &Path, args: &str) {
    let mut command = media.ffmpeg().command();
    command.current_dir(folder).args(["-loglevel", "error"]);
    assert!(command.args(args.split(' ')).status().unwrap().success());
}

/// What ffmpeg says about a file.
fn said(media: &FfmpegMedia, file: &Path) -> String {
    let mut command = media.ffmpeg().command();
    let output = command
        .args(["-loglevel", "info", "-i"])
        .arg(file)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The number of the picture of `testsrc`-like files whose light grows with every picture, at a time of the take.
fn light(media: &FfmpegMedia, file: &Path, at: Duration) -> u8 {
    let probe = media.probe(file, &Halt::default()).unwrap();
    let ask = PictureAsk {
        file: file.to_owned(),
        file_start: Duration::ZERO,
        origin: probe.start,
        at,
        rate: FrameRate::new(25, 1).unwrap(),
        size: crate::scene::CanvasSize::new(64, 48),
        use_hardware: false,
    };
    let picture = media.pictures(&ask).unwrap().next().unwrap().unwrap();
    picture.data()[24 * 64 + 32]
}

/// How loud each tenth of a second of a sound is.
fn loudness(media: &FfmpegMedia, file: &Path, stream: usize, tenths: usize) -> Vec<f32> {
    let probe = media.probe(file, &Halt::default()).unwrap();
    let ask = SoundAsk {
        at: Duration::ZERO,
        sounds: vec![SoundInput {
            file: file.to_owned(),
            stream,
            file_start: Duration::ZERO,
            origin: probe.start,
        }],
    };
    let mut stream = media.sounds(&ask).unwrap();
    let mut part = vec![0.0; SOUND_RATE as usize / 10 * 2];
    let mut read = || {
        stream.read(&mut part).unwrap();
        part.iter()
            .fold(0.0_f32, |most, sample| most.max(sample.abs()))
    };
    (0..tenths).map(|_| read()).collect()
}

/// A film of four seconds that gets lighter with every picture, and beeps for a tenth of a second at every full one.
const FILM: &str = "-f lavfi -i color=black:s=64x48:r=25:d=4,geq=lum='16+2*N':cb=128:cr=128 -f lavfi -i \
                    aevalsrc=0.4*sin(880*PI*t)*lt(mod(t\\,1)\\,0.1):s=48000:d=4";

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_trimmed_film_is_one_file_with_its_sounds() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let halt = Halt::default();
    fs::write(
        dir.path().join("words.srt"),
        "1\n00:00:01,000 --> 00:00:02,000\nHello\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("chapters.txt"),
        ";FFMETADATA1\ntitle=A film\nlocation=+52.5200+013.4050/\n[CHAPTER]\nTIMEBASE=1/1\nSTART=0\nEND=2\ntitle=One\n",
    )
    .unwrap();
    let more = "-i words.srt -i chapters.txt -map 0 -map 1 -map 1 -map 2 -map_metadata 3 -metadata:s:a:1 language=ger";
    let codecs = "-c:v libx264 -crf 4 -g 50 -bf 3 -pix_fmt yuv420p -c:a flac";
    make(
        &media,
        dir.path(),
        &format!("{FILM} {more} {codecs} film.mkv"),
    );
    let mp4 = "-i chapters.txt -map 0 -map 1 -map 1 -map_metadata 2 -c:v libx264 -crf 4 -bf 3 -pix_fmt yuv420p -c:a aac";
    make(&media, dir.path(), &format!("{FILM} {mp4} film.mp4"));
    // It counts from another time, and nobody can go to an exact place in it.
    make(
        &media,
        dir.path(),
        &format!("{FILM} {mp4} -bsf:v h264_mp4toannexb film.ts"),
    );
    let probe = |name: &str| media.probe(&dir.path().join(name), &halt).unwrap();
    let film = probe("film.mkv");
    assert!(film.about.has_subtitles && film.about.has_chapters && !film.about.has_cover);
    assert!(probe("film.ts").start > SECOND && probe("film.ts").about.is_rough);

    for (name, format) in [
        ("film.mkv", ClipFormat::Mkv),
        ("film.mp4", ClipFormat::Mp4),
        ("film.ts", ClipFormat::Mkv),
        ("film.mkv", ClipFormat::Mp4),
    ] {
        let from = dir.path().join(name);
        let to = dir.path().join(format!("new.{}", format.ending()));
        // From the 31st picture on, which is at 1.2 s, for two seconds.
        let job = job(&from, format, trimmed(1200, 3200));
        let written = save_file(&media, &writer, &job, &to, &halt, &mut |_| {}).unwrap();
        assert_eq!(written, Written::default(), "{name}");
        let found = media.probe(&to, &halt).unwrap();
        assert_eq!(found.sounds, 2, "{name}");
        let length = found.end.unwrap() - found.start;
        assert!(
            length.abs_diff(2 * SECOND) < Duration::from_millis(80),
            "{name}: {length:?}"
        );
        let first = light(&media, &to, Duration::ZERO);
        // Within what an encoder does to a color.
        assert!(first.abs_diff(16 + 60) <= 1, "{name} begins with {first}");
        let last = light(&media, &to, Duration::from_millis(1960));
        assert!(last.abs_diff(16 + 158) <= 1, "{name} ends with {last}");
        for stream in 0..2 {
            let loud = loudness(&media, &to, stream, 20);
            let beeps: Vec<_> = (0..20).filter(|at| loud[*at] > 0.2).collect();
            assert_eq!(beeps, [8, 18], "{name}: {loud:?}");
        }
        if name != "film.ts" {
            assert_eq!(found.about.title.as_deref(), Some("A film"), "{name}");
        }
        // For others there is no place in it.
        let words = said(&media, &to);
        assert_eq!(
            words.contains("52.52"),
            name != "film.ts",
            "{name}: {words}"
        );
        let job = FileSave {
            is_for_others: true,
            ..job
        };
        save_file(&media, &writer, &job, &to, &halt, &mut |_| {}).unwrap();
        assert!(!said(&media, &to).contains("52.52"), "{name}");
    }
    // Without a change it is copied, but not where it was made.
    let (from, to) = (dir.path().join("film.mp4"), dir.path().join("copy.mp4"));
    let copy = FileSave {
        is_for_others: true,
        ..job(&from, ClipFormat::Mp4, Edit::default())
    };
    save_file(&media, &writer, &copy, &to, &halt, &mut |_| {}).unwrap();
    let words = said(&media, &to);
    assert!(
        words.contains("A film") && !words.contains("52.52"),
        "{words}"
    );
    let names = fs::read_dir(dir.path()).unwrap().count();
    // Nothing is left beside what was made.
    assert_eq!(names, 8);
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_trimmed_song_keeps_its_tags_and_its_cover() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let halt = Halt::default();
    make(
        &media,
        dir.path(),
        "-f lavfi -i color=red:s=32x32 -frames:v 1 cover.png",
    );
    let sound = "-f lavfi -i aevalsrc=0.4*sin(880*PI*t)*lt(mod(t\\,1)\\,0.1):s=44100:d=4";
    let tags =
        "-metadata title=Song -metadata artist=Somebody -metadata album=Album -metadata track=3";
    let cover = "-i cover.png -map 0 -map 1 -c:v copy -disposition:v attached_pic";
    for (name, how) in [
        ("song.mp3", "-c:a libmp3lame -b:a 128k"),
        ("song.m4a", "-c:a aac"),
        ("song.flac", "-c:a flac"),
    ] {
        make(
            &media,
            dir.path(),
            &format!("{sound} {cover} {tags} {how} {name}"),
        );
    }
    make(
        &media,
        dir.path(),
        &format!("{sound} {tags} -c:a libopus song.opus"),
    );
    make(
        &media,
        dir.path(),
        &format!("{sound} {tags} -c:a libvorbis song.ogg"),
    );
    let sounds = |format| ClipFormat::Sound(format);
    for (name, format) in [
        ("song.mp3", sounds(AudioFileFormat::Mp3)),
        ("song.m4a", sounds(AudioFileFormat::M4a)),
        ("song.flac", sounds(AudioFileFormat::Flac)),
        ("song.mp3", sounds(AudioFileFormat::Opus)),
        ("song.opus", sounds(AudioFileFormat::Opus)),
        ("song.opus", sounds(AudioFileFormat::Mp3)),
        ("song.ogg", sounds(AudioFileFormat::Ogg)),
    ] {
        let from = dir.path().join(name);
        let to = dir.path().join(format!("new.{}", format.ending()));
        let before = media.probe(&from, &halt).unwrap();
        let has_cover = !name.contains(".o");
        assert_eq!(before.about.has_cover, has_cover, "{name}");
        let job = job(&from, format, trimmed(500, 2500));
        let written = save_file(&media, &writer, &job, &to, &halt, &mut |_| {}).unwrap();
        assert_eq!(written, Written::default(), "{name}");
        let found = media.probe(&to, &halt).unwrap();
        let about = &found.about;
        let ending = format.ending();
        assert_eq!(about.title.as_deref(), Some("Song"), "{name} as {ending}");
        assert_eq!(
            about.artist.as_deref(),
            Some("Somebody"),
            "{name} as {ending}"
        );
        assert_eq!(about.album.as_deref(), Some("Album"), "{name} as {ending}");
        assert_eq!(
            about.has_cover,
            has_cover && format.has_cover(),
            "{name} as {ending}"
        );
        let loss = FileLoss::of(&before.about, format);
        assert_eq!(loss.cover, has_cover && !about.has_cover);
        assert!((found.picture, found.sounds) == (None, 1));
        let loud = loudness(&media, &to, 0, 20);
        let beeps: Vec<_> = (0..20).filter(|at| loud[*at] > 0.2).collect();
        assert_eq!(beeps, [5, 15], "{name} as {ending}: {loud:?}");
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn giving_up_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let how = "-f lavfi -i testsrc2=s=1280x720:r=60:d=20 -c:v libx264 -preset ultrafast film.mkv";
    make(&media, dir.path(), how);
    let from = dir.path().join("film.mkv");
    let mut edit = trimmed(1000, 19_000);
    edit.change_track(FILE, |track| track.look.contrast = 0.2);
    let job = job(&from, ClipFormat::Mkv, edit);
    let halt = Halt::default();
    let own = halt.clone();
    let to = dir.path().join("new.mkv");
    let result = save_file(&media, &writer, &job, &to, &halt, &mut |done| {
        if done > 0.0 {
            own.set();
        }
    });
    assert!(matches!(result, Err(RecorderError::Closed)), "{result:?}");
    let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}
