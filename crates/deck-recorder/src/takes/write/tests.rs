use super::*;
use crate::encoder::Backend;
use crate::ffmpeg::Ffmpeg;
use crate::takes::draw::difference;
use crate::takes::fake::{FakeFile, FakeMedia, FakeWriter, picture_number, picture_of};
use crate::takes::media::{PictureAsk, SoundAsk, SoundInput};
use crate::takes::{DrawAsk, FfmpegMedia, SOUND_RATE, TextLayer, VideoDrawer};
use deck_core::color::Rgb;
use deck_core::media::VideoFrame;
use std::process::Stdio;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

fn settings() -> FileSettings {
    FileSettings::from(&RecorderSettings {
        encoder: EncoderPreference::Software,
        quality: Quality::Best,
        ..RecorderSettings::default()
    })
}

fn kept(stream: usize) -> KeptSound {
    KeptSound {
        stream,
        id: format!("Game/{stream}"),
    }
}

fn ask(file: impl Into<PathBuf>, picture: Option<PictureInfo>, trim: Range<u64>) -> WriteAsk {
    WriteAsk {
        file: file.into(),
        file_start: Duration::ZERO,
        file_end: Some(10 * SECOND),
        picture,
        sounds: vec![kept(0)],
        has_all_sounds: true,
        edit: Arc::new(Edit {
            start_ms: trim.start,
            end_ms: Some(trim.end),
            ..Edit::default()
        }),
        video: "Game".to_owned(),
        length: 10 * SECOND,
        chapters: None,
        settings: settings(),
        foreign: Foreign::default(),
    }
}

fn video() -> Option<PictureInfo> {
    FakeFile::video(64, 48).picture
}

/// Without what every file may be, which is always the same.
fn text(args: Vec<OsString>) -> String {
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let args = args.join(" ");
    let may_open = "-protocol_whitelist file,pipe -format_whitelist ";
    let (before, after) = args.split_once(may_open).unwrap();
    let (_, after) = after.split_once(' ').unwrap();
    format!("{before}{after}")
}

#[test]
fn only_what_is_cut_is_encoded() {
    let way = |picture, trim: Range<u64>, change: &dyn Fn(&mut WriteAsk)| {
        let mut ask = ask("/x.mkv", picture, trim);
        change(&mut ask);
        ask.way()
    };
    let nothing = |_: &mut WriteAsk| {};
    assert_eq!(way(video(), 0..10_000, &nothing), Way::Keep);
    assert_eq!(way(video(), 0..9000, &nothing), Way::Encode);
    assert_eq!(way(video(), 1000..10_000, &nothing), Way::Encode);
    // It came after the start and went before the end.
    let inside = |ask: &mut WriteAsk| {
        ask.file_start = 3 * SECOND;
        ask.file_end = Some(5 * SECOND);
    };
    assert_eq!(way(video(), 0..6000, &inside), Way::Keep);
    assert_eq!(way(video(), 2000..6000, &inside), Way::Move);
    assert_eq!(way(None, 2000..6000, &inside), Way::Encode);
    assert_eq!(way(video(), 3001..6000, &inside), Way::Encode);
    // One whose end is not known is cut if there is a trim at all.
    let endless = |ask: &mut WriteAsk| ask.file_end = None;
    assert_eq!(way(video(), 0..10_000, &endless), Way::Keep);
    assert_eq!(way(video(), 0..9999, &endless), Way::Encode);
    // Without one of its sounds, and smaller.
    let fewer = |ask: &mut WriteAsk| ask.has_all_sounds = false;
    assert_eq!(way(video(), 0..10_000, &fewer), Way::Move);
    let smaller = |ask: &mut WriteAsk| {
        ask.settings.video.size = Some(CanvasSize::new(33, 25));
    };
    assert_eq!(way(video(), 0..10_000, &smaller), Way::Encode);
    // With a text on it, while that is seen.
    let with_text = |video: &'static str, start_ms| {
        move |ask: &mut WriteAsk| {
            let mut text = TextLayer::new(video, Duration::ZERO, ask.length);
            (text.start_ms, text.end_ms) = (start_ms, start_ms + 1000);
            Arc::make_mut(&mut ask.edit).texts.push(text);
        }
    };
    let mine = with_text("Game", 2000);
    assert_eq!(way(video(), 0..10_000, &mine), Way::Encode);
    assert_eq!(way(None, 0..10_000, &mine), Way::Keep);
    let other = with_text("Camera", 2000);
    assert_eq!(way(video(), 0..10_000, &other), Way::Keep);
    let ended = |ask: &mut WriteAsk| {
        with_text("Game", 6000)(ask);
        ask.file_end = Some(5 * SECOND);
    };
    assert_eq!(way(video(), 0..10_000, &ended), Way::Keep);
    // With effects on a sound, the pictures stay.
    let louder = |sound: &'static str| {
        move |ask: &mut WriteAsk| {
            let edit = Arc::make_mut(&mut ask.edit);
            edit.change_track(sound, |track| track.sound.volume_db = 3.0);
        }
    };
    assert_eq!(
        way(video(), 0..10_000, &louder("Game/0")),
        Way::EncodeSounds
    );
    assert_eq!(way(None, 0..10_000, &louder("Game/0")), Way::Encode);
    assert_eq!(way(video(), 0..9000, &louder("Game/0")), Way::Encode);
    assert_eq!(way(video(), 0..10_000, &louder("Game/1")), Way::Keep);
    assert_eq!(way(video(), 0..10_000, &louder("Camera/0")), Way::Keep);
    let cropped = |ask: &mut WriteAsk| {
        let edit = Arc::make_mut(&mut ask.edit);
        edit.change_track("Game", |track| track.crop.left = 0.25);
    };
    assert_eq!(way(video(), 0..10_000, &cropped), Way::Encode);
    let mut half = ask("/x.mkv", video(), 0..10_000);
    cropped(&mut half);
    assert_eq!(half.new_size(), Some(CanvasSize::new(48, 48)));
    let mut small = ask("/x.mkv", video(), 0..10_000);
    smaller(&mut small);
    assert_eq!(small.new_size(), Some(CanvasSize::new(32, 24)));
}

#[test]
fn times_of_the_new_file() {
    let mut late = ask("/x.mkv", video(), 2000..8000);
    late.file_start = 3 * SECOND;
    late.file_end = Some(7 * SECOND);
    assert_eq!((late.new_start(), late.new_length()), (SECOND, 5 * SECOND));
    late.picture = None;
    assert_eq!(late.new_start(), Duration::ZERO);
}

#[test]
fn command_lines() {
    let encoder = |backend| Encoder {
        backend,
        codec: VideoCodec::H264,
        device: (backend == Backend::Vaapi).then(|| "/dev/dri/renderD128".into()),
    };
    // The 61st picture begins at 1016.7 ms, which is 1016 in the edit.
    let mut cut = ask("/a b/x.mkv", video(), 1016..5000);
    let args = text(encode_args(
        &cut,
        Some(&encoder(Backend::Software)),
        None,
        None,
        None,
        Path::new("y.mkv"),
    ));
    let wanted = "-noaccurate_seek -seek_timestamp 1 -ss 0.016000 -copyts -i file:/a b/x.mkv \
                  -filter_complex [0:V:0]settb=AVTB,setpts='max(PTS-1000,1016166)',\
                  fps=60:start_time=1.016666:round=up,tpad=stop=-1:stop_mode=clone,\
                  trim=end_frame=239,settb=AVTB,setpts='max(PTS-1016000,0)',\
                  scale=64:48:out_color_matrix=bt709:out_range=tv,format=nv12[v];\
                  [0:a:0]atrim=start=1.016000:end=5.000000,asetpts=PTS-1.016000/TB,\
                  aresample=async=1:min_hard_comp=0.01:first_pts=0,asetnsamples=n=1024:p=0[a0] \
                  -map [v] -c:v libx264";
    assert!(args.starts_with(wanted), "{args}");
    assert!(
        args.contains("-fps_mode passthrough") && !args.contains("vfr"),
        "{args}"
    );
    assert!(args.contains("-map_chapters -1") && args.contains("-c:a aac -b:a 192k"));
    assert!(args.ends_with("-f matroska file:y.mkv"), "{args}");

    // A stream has one filter, also where the encoder brings its own.
    cut.chapters = Some(";FFMETADATA1".into());
    let args = text(encode_args(
        &cut,
        Some(&encoder(Backend::Vaapi)),
        None,
        None,
        None,
        Path::new("y.mp4"),
    ));
    assert!(args.starts_with("-init_hw_device vaapi=gpu:"), "{args}");
    assert!(
        args.contains("format=nv12,hwupload[v]") && !args.contains("-vf"),
        "{args}"
    );
    assert!(args.contains("-f ffmetadata -i pipe:0") && args.contains("-map_chapters 1"));
    assert!(args.contains("-movflags +faststart"));

    // The pictures come through this program, with the numbers they had.
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("y.part.mkv");
    assert!(Feed::new(&cut, cut.new_size(), &[], &to).unwrap().is_none());
    let edit = Arc::make_mut(&mut cut.edit);
    edit.change_track("Game", |track| track.look.contrast = 0.5);
    let feed = Feed::new(&cut, cut.new_size(), &[], &to).unwrap().unwrap();
    let args = text(encode_args(
        &cut,
        Some(&encoder(Backend::Software)),
        None,
        Some(&feed),
        None,
        &to,
    ));
    let wanted = "chapters -f matroska -i pipe:0 -filter_complex [2:v:0]settb=AVTB,\
                  setparams=range=tv:colorspace=bt709,format=nv12[v];[0:a:0]atrim=";
    assert!(args.contains(wanted), "{args}");
    assert!(args.contains("-map_chapters 1"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    drop(feed);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    // Of two sounds one is louder. The rest is copied.
    let mut louder = ask("/x.mkv", video(), 0..10_000);
    louder.sounds.push(kept(1));
    let edit = Arc::make_mut(&mut louder.edit);
    edit.change_track("Game/1", |track| track.sound.volume_db = 3.0);
    let formats = [48_000, 44_100].map(|rate| SoundFormat { rate, channels: 1 });
    let feed = Feed::new(&louder, None, &formats, &to).unwrap();
    let args = text(move_args(&louder, feed.as_ref(), None, &to));
    let wanted = "-copyts -i file:/x.mkv -f matroska -i pipe:0 -filter_complex \
                  [1:a:0]aresample=async=1:min_hard_comp=0.01:first_pts=0,\
                  aresample=44100,pan=mono|c0=c0,asetnsamples=n=1024:p=0[a1] -map 0:V:0 -map 0:a:0 -map [a1]";
    assert!(args.starts_with(wanted), "{args}");
    assert!(
        args.contains("-c:v copy -c:a aac -b:a 192k -c:a:0 copy"),
        "{args}"
    );

    let mut moved = ask("/x.mkv", video(), 2000..10_000);
    moved.file_start = 3 * SECOND;
    let args = text(move_args(&moved, None, None, Path::new("y.mkv")));
    let wanted = "-copyts -itsoffset -2.000000 -i file:/x.mkv -map 0:V:0 -map 0:a:0";
    assert!(
        args.starts_with(wanted) && args.contains("-c copy"),
        "{args}"
    );

    let sound = ask("/x.wav", None, 0..5000);
    let args = text(encode_args(
        &sound,
        None,
        Some("pcm_s16le"),
        None,
        None,
        Path::new("y.wav"),
    ));
    assert!(
        args.contains("-c:a pcm_s16le") && args.contains("-f wav"),
        "{args}"
    );
    let args = text(encode_args(
        &sound,
        None,
        None,
        None,
        None,
        Path::new("y.flac"),
    ));
    assert!(
        args.contains("-c:a flac") && !args.contains("sample_fmt"),
        "{args}"
    );
}

#[test]
fn a_file_of_somebody_else_counts_from_its_own_start() {
    let mut film = ask("/x.mp4", video(), 2000..5000);
    film.foreign.origin = SECOND;
    let encoder = Encoder {
        backend: Backend::Software,
        codec: VideoCodec::H264,
        device: None,
    };
    let to = Path::new("y.mp4");
    let args = |ask: &WriteAsk| text(encode_args(ask, Some(&encoder), None, None, None, to));
    let wanted = "-noaccurate_seek -seek_timestamp 1 -ss 2.000000 -copyts -itsoffset -1.000000 -i";
    assert!(args(&film).starts_with(wanted), "{}", args(&film));
    // Where nobody can go to a place, it is read from the start.
    film.foreign.is_rough = true;
    let wanted = "-copyts -itsoffset -1.000000 -i";
    assert!(args(&film).starts_with(wanted), "{}", args(&film));
    film.foreign = Foreign {
        is_for_others: true,
        ..Foreign::default()
    };
    film.edit = Arc::default();
    assert_eq!(film.way(), Way::Move, "it says too much about itself");
    let tags = [("title".to_owned(), "A = B".to_owned())];
    let args = text(move_args(&film, None, Some(&tags), to));
    let wanted = "-map_metadata -1 -map_chapters -1 -map_metadata:s:v -1 -metadata title=A = B";
    assert!(args.contains(wanted), "{args}");
    film.foreign.is_converted = true;
    assert_eq!(film.way(), Way::Encode);
}

#[test]
fn only_what_everybody_may_know_is_for_others() {
    let text = ";FFMETADATA1\ntitle=One\\=two\\\nthree\nlocation=+52.5+13.4/\nARTIST=\\#me\n\
                com.apple.quicktime.make=Phone\n[STREAM]\ntitle=Video\n";
    let tags = tags_for_others(text);
    let tags: Vec<_> = tags.iter().map(|(a, b)| (&**a, &**b)).collect();
    assert_eq!(tags, [("title", "One=two\nthree"), ("artist", "#me")]);
    assert_eq!(tags_for_others(""), []);
    assert_eq!(tags_for_others(";FFMETADATA1"), []);
}

#[test]
fn an_edited_file_keeps_its_format_if_it_can_be_written() {
    let of = |name: &str, has_pictures| extension_for(Path::new(name), has_pictures);
    assert_eq!(
        [of("a.mkv", true), of("a.MP4", true), of("a.webm", true)],
        ["mkv", "mp4", "mkv"]
    );
    assert_eq!(
        [of("a.OGG", false), of("a.wav", false), of("a.mka", false)],
        ["ogg", "wav", "flac"]
    );
}

#[test]
fn a_file_is_there_when_it_is_complete_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("x.mkv"), dir.path().join("y.mkv"));
    let media = FakeMedia::default();
    let write = |ask: &WriteAsk, writer: &FakeWriter, to: &Path, halt: &Halt| {
        write_file(&media, writer, ask, to, halt, &mut |_| {})
    };
    let names = || {
        let files = fs::read_dir(dir.path())
            .unwrap()
            .map(|file| file.unwrap().file_name());
        let mut names: Vec<_> = files.map(|name| name.into_string().unwrap()).collect();
        names.sort();
        names
    };
    fs::write(&from, "the original").unwrap();
    fs::write(&to, "another one").unwrap();
    let kept = ask(&from, video(), 0..10_000);
    let cut = ask(&from, video(), 1000..5000);
    let halt = Halt::default();

    // It fails, it writes something else than it should, and it is stopped on the way.
    let writer = FakeWriter::new(&media);
    writer.fail_at(1);
    assert!(write(&cut, &writer, &to, &halt).is_err());
    let writer = FakeWriter::new(&media);
    writer.write_wrong();
    let error = write(&cut, &writer, &to, &halt).unwrap_err();
    assert!(matches!(error, RecorderError::BadFile { .. }), "{error}");
    let writer = FakeWriter::new(&media);
    writer.stop_at(1, &halt);
    let error = write(&cut, &writer, &to, &halt).unwrap_err();
    assert!(matches!(error, RecorderError::Closed), "{error}");
    let error = write(&kept, &writer, &to, &halt).unwrap_err();
    assert!(matches!(error, RecorderError::Closed), "{error}");
    assert_eq!(fs::read_to_string(&to).unwrap(), "another one");
    assert_eq!(names(), ["x.mkv", "y.mkv"]);

    let halt = Halt::default();
    let writer = FakeWriter::new(&media);
    write(&kept, &writer, &to, &halt).unwrap();
    assert_eq!(fs::read_to_string(&to).unwrap(), "the original");
    assert_eq!(writer.asked().len(), 0);
    // Over the file that is read.
    write(&cut, &writer, &from, &halt).unwrap();
    assert_ne!(fs::read_to_string(&from).unwrap(), "the original");
    assert_eq!(names(), ["x.mkv", "y.mkv"]);

    // Somebody has a file with the name that this one has meanwhile.
    fs::write(dir.path().join("y.part.mkv"), "mine").unwrap();
    writer.fail_at(writer.asked().len() + 1);
    assert!(write(&cut, &writer, &to, &halt).is_err());
    write(&cut, &writer, &to, &halt).unwrap();
    assert_eq!(names(), ["x.mkv", "y.mkv", "y.part.mkv"]);
    let theirs = fs::read_to_string(dir.path().join("y.part.mkv")).unwrap();
    assert_eq!(theirs, "mine");
}

// The tests below run ffmpeg on files that they make themselves in a temporary folder.

fn real() -> (FfmpegMedia, FfmpegWriter) {
    let ffmpeg = Ffmpeg::locate(None).unwrap();
    let writer = FfmpegWriter::new(EncoderCatalog::new(ffmpeg.clone()));
    (FfmpegMedia::new(ffmpeg), writer)
}

/// All of the file could be read, whatever ffmpeg says to itself.
fn write_whole(
    media: &FfmpegMedia,
    writer: &FfmpegWriter,
    ask: &WriteAsk,
    to: &Path,
    progress: &mut dyn FnMut(f32),
) {
    let written = write_file(media, writer, ask, to, &Halt::default(), progress).unwrap();
    assert_eq!(written, Written::default(), "{}", ask.file.display());
}

/// Ten seconds of pictures that say their number, 60 per second at `times`, with a sound that clicks once a
/// second, encoded as the recorder does.
fn film(media: &FfmpegMedia, file: &Path, filter: &str, sound: &str) {
    let mut command = media.ffmpeg().command();
    command.args("-f rawvideo -pix_fmt nv12 -s 64x48 -r 60 -i pipe:0".split(' '));
    command.args(["-f", "lavfi", "-i", CLICKS, "-vf", filter]);
    command.args("-fps_mode passthrough -c:v libx264 -crf 10 -bf 3 -g 120".split(' '));
    command.args(sound.split(' ')).args(["-shortest"]).arg(file);
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    for number in 0..600 {
        pipe.write_all(picture_of(number, 64, 48).data()).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success());
}

/// 20 ms of a tone at every full second.
const CLICKS: &str = "aevalsrc=exprs='0.5*sin(2*PI*1000*t)*lt(mod(t,1),0.02)':s=48000:d=10,\
                      aformat=channel_layouts=stereo";

/// The picture at each of these times.
fn pictures(media: &FfmpegMedia, file: &Path, times: &[u64]) -> Vec<u16> {
    let rate = FrameRate::whole(1000);
    let look = |ms: &u64| {
        let ask = PictureAsk {
            file: file.to_owned(),
            file_start: Duration::ZERO,
            origin: Duration::ZERO,
            at: Duration::from_millis(*ms),
            rate,
            size: CanvasSize::new(64, 48),
            use_hardware: false,
        };
        let picture = media.pictures(&ask).unwrap().next().unwrap().unwrap();
        picture_number(&picture).unwrap()
    };
    times.iter().map(look).collect()
}

/// When clicks begin, in milliseconds.
fn clicks(media: &FfmpegMedia, file: &Path, length: Duration) -> Vec<f64> {
    let sound = SoundInput {
        file: file.to_owned(),
        stream: 0,
        file_start: Duration::ZERO,
        origin: Duration::ZERO,
    };
    let ask = SoundAsk {
        at: Duration::ZERO,
        sounds: vec![sound],
    };
    let frames = (length.as_secs_f64() * f64::from(SOUND_RATE)) as usize;
    let mut out = vec![0.0; 2 * frames];
    media.sounds(&ask).unwrap().read(&mut out).unwrap();
    let mut found: Vec<f64> = Vec::new();
    let mut quiet = usize::MAX / 2;
    for (n, stereo) in out.chunks(2).enumerate() {
        if stereo[0].abs() > 0.05 {
            if quiet > 4800 {
                found.push(n as f64 / 48.0);
            }
            quiet = 0;
        } else {
            quiet += 1;
        }
    }
    found
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_cut_is_exact_in_picture_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    for (name, sound) in [
        ("x.mkv", "-c:a aac"),
        ("x.mp4", "-c:a aac"),
        ("opus.mkv", "-c:a libopus"),
        ("flac.mkv", "-c:a flac"),
    ] {
        let from = dir.path().join(name);
        film(&media, &from, "null", sound);
        // Off the grid of the pictures, between key frames: picture 201 begins at 3350, and 202 at 3367 ms.
        let mut ask = ask(&from, video(), 3360..7655);
        if let Some(codec) = [AudioCodec::Opus, AudioCodec::Flac]
            .into_iter()
            .find(|codec| name.starts_with(&codec.name().to_lowercase()))
        {
            ask.settings.sound.codec = codec;
        }
        let to = dir.path().join(format!("cut {name}"));
        let mut heard = Vec::new();
        let mut progress = |done| heard.push(done);
        write_whole(&media, &writer, &ask, &to, &mut progress);
        let probe = media.probe(&to, &Halt::default()).unwrap();
        let end = probe.end.unwrap();
        assert!(end.abs_diff(4295 * MS) <= 25 * MS, "{name} ends at {end:?}");
        assert_eq!(probe.sounds, 1);
        // Picture n begins at n / 60 - 3.36 s, as exactly as Matroska can say.
        let found = pictures(&media, &to, &[0, 5, 10, 21, 26, 640, 4270, 4400]);
        assert_eq!(found, [201, 201, 202, 202, 203, 240, 457, 459], "{name}");
        let found = clicks(&media, &to, 4 * SECOND);
        let wanted = [640.0, 1640.0, 2640.0, 3640.0];
        assert_eq!(found.len(), 4, "{name}: {found:?}");
        for (found, wanted) in found.iter().zip(wanted) {
            assert!(
                (found - wanted).abs() < 2.0,
                "{name}: {found} instead of {wanted}"
            );
        }
        assert!(heard.last().is_some_and(|last| *last > 0.9), "{heard:?}");
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn what_stands_still_is_held_to_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let (from, to) = (dir.path().join("x.mkv"), dir.path().join("y.mkv"));
    // Nothing new between the pictures 59 and 60, for four seconds.
    film(
        &media,
        &from,
        "setpts='if(lt(N,60),N,N+240)/60/TB'",
        "-c:a aac",
    );
    let ask = ask(&from, video(), 2000..4000);
    write_whole(&media, &writer, &ask, &to, &mut |_| {});
    let end = media.probe(&to, &Halt::default()).unwrap().end.unwrap();
    assert!(end.abs_diff(2 * SECOND) <= 25 * MS, "{end:?}");
    assert_eq!(pictures(&media, &to, &[0, 1000, 1990]), [59; 3]);
}

/// As the recorder writes a source whose unchanged frames are left out: something new now and then, a frame at
/// least every two seconds, and a still end.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn an_uneven_file_is_encoded_with_an_even_rate() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let (from, to) = (dir.path().join("x.mkv"), dir.path().join("y.mkv"));
    // The numbers of the pictures are those of their frames.
    let there = [0, 60, 61, 90, 120, 240, 241, 242, 330, 360, 480, 599];
    let select: Vec<_> = there.iter().map(|n| format!("eq(n,{n})")).collect();
    film(
        &media,
        &from,
        &format!("select='{}'", select.join("+")),
        "-c:a aac",
    );
    let probe = media.probe(&from, &Halt::default()).unwrap();
    assert_eq!(probe.picture.unwrap().fps, Some(FrameRate::FPS_60));
    assert!(probe.end.unwrap().abs_diff(10 * SECOND) < 30 * MS);
    let on = |ms: u64| *there.iter().rfind(|n| **n * 1000 / 60 <= ms).unwrap() as u16;
    let times = [0, 500, 1010, 1100, 1700, 3990, 4030, 5600, 9000, 9970];
    assert_eq!(pictures(&media, &from, &times), times.map(on));

    // It begins and ends where nothing happens.
    for (range, drawn) in [(2500..9500, false), (700..7300, false), (2500..9500, true)] {
        let mut ask = ask(&from, video(), range.clone());
        if drawn {
            // Then the pictures go through this program.
            let mut edit = Edit::clone(&ask.edit);
            edit.fade_in_ms = 1;
            ask.edit = edit.into();
        }
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        let length = range.end - range.start;
        let mut list = media.ffmpeg().command();
        list.arg("-i").arg(&to);
        list.args("-map 0:v:0 -c copy -copyts -f framecrc -".split(' '));
        let list = String::from_utf8(list.output().unwrap().stdout).unwrap();
        let shown = list.lines().filter(|line| !line.starts_with('#'));
        let mut shown: Vec<i64> = shown
            .map(|line| line.split(',').nth(2).unwrap().trim().parse().unwrap())
            .collect();
        shown.sort_unstable();
        // In milliseconds, so one of 60 a second comes after 16 or 17.
        assert_eq!(shown[0], 0);
        let steps = shown.windows(2).map(|pair| pair[1] - pair[0]);
        assert!(
            steps.clone().all(|step| (15..=18).contains(&step)),
            "{shown:?}"
        );
        let count = shown.len() as u64;
        assert!(
            count.abs_diff(length * 60 / 1000) <= 1,
            "{count} for {length} ms"
        );
        let end = media.probe(&to, &Halt::default()).unwrap().end.unwrap();
        assert!(end.abs_diff(length as u32 * MS) <= 30 * MS, "{end:?}");
        // The first frame is black where it fades in.
        let times = [40, 600, 1530, 2000, 3500, length - 40];
        let wanted = times.map(|ms| on(range.start + ms));
        assert_eq!(pictures(&media, &to, &times), wanted, "{range:?} {drawn}");
        let first = 1000 - range.start % 1000;
        for (n, click) in clicks(&media, &to, 3 * SECOND).iter().enumerate() {
            let wanted = (first + 1000 * n as u64) as f64;
            assert!((click - wanted).abs() < 2.0, "{click} instead of {wanted}");
        }
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_file_that_came_later_moves_without_loss() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let (from, late) = (dir.path().join("x.mkv"), dir.path().join("late.mkv"));
    film(&media, &from, "null", "-c:a aac");
    let mut command = media.ffmpeg().command();
    command
        .args(["-itsoffset", "5", "-copyts", "-i"])
        .arg(&from);
    command.args("-map 0 -c copy".split(' ')).arg(&late);
    assert!(command.status().unwrap().success());
    let end = media.probe(&late, &Halt::default()).unwrap().end;
    let mut ask = ask(&late, video(), 3000..20_000);
    (ask.file_start, ask.file_end, ask.length) = (5 * SECOND, end, 20 * SECOND);
    assert_eq!(ask.way(), Way::Move);
    let to = dir.path().join("y.mkv");
    write_whole(&media, &writer, &ask, &to, &mut |_| {});
    let moved = media.probe(&to, &Halt::default()).unwrap().end.unwrap();
    assert!(moved.abs_diff(12 * SECOND) <= 50 * MS, "{moved:?}");
    assert_eq!(pictures(&media, &to, &[2000, 3000, 5000]), [0, 60, 180]);
    let found = clicks(&media, &to, 4 * SECOND);
    assert!((found[1] - 3000.0).abs() < 3.0, "{found:?}");

    // And cut in the middle of what came later, or before it.
    for (start, times, wanted, click) in [
        (6500, [0, 500, 1500], [90, 120, 180], 500.0),
        (4500, [500, 1000, 2000], [0, 30, 90], 500.0),
    ] {
        let edit = Edit {
            start_ms: start,
            end_ms: Some(14_000),
            ..Edit::default()
        };
        ask.edit = Arc::new(edit);
        assert_eq!(ask.way(), Way::Encode);
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        assert_eq!(pictures(&media, &to, &times), wanted, "from {start}");
        let found = clicks(&media, &to, 4 * SECOND);
        assert!((found[0] - click).abs() < 3.0, "from {start}: {found:?}");
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn every_format_of_sound_is_cut_at_the_sample() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    for format in AudioFileFormat::ALL {
        for (depth, rate) in [(BitDepth::Bits16, 44_100), (BitDepth::Bits24, 48_000)] {
            let name = format!("{rate}.{}", format.extension());
            let from = dir.path().join(&name);
            let mut command = media.ffmpeg().command();
            command.args(["-f", "lavfi", "-i", CLICKS]);
            let rate = match format {
                AudioFileFormat::Ogg | AudioFileFormat::Opus => 48_000,
                _ => rate,
            };
            command.args(["-ar", &rate.to_string()]);
            command
                .args(format.codec_args(192, depth))
                .args(format.container_args());
            assert!(command.arg(&from).status().unwrap().success());
            let mut ask = ask(&from, None, 2345..7655);
            ask.file_end = media.probe(&from, &Halt::default()).unwrap().end;
            let to = dir.path().join(format!("cut {name}"));
            write_whole(&media, &writer, &ask, &to, &mut |_| {});
            let end = media.probe(&to, &Halt::default()).unwrap().end.unwrap();
            assert!(end.abs_diff(5310 * MS) <= 60 * MS, "{name} ends at {end:?}");
            let found = clicks(&media, &to, 5 * SECOND);
            let wanted = [655.0, 1655.0, 2655.0, 3655.0, 4655.0];
            assert_eq!(found.len(), 5, "{name}: {found:?}");
            for (found, wanted) in found.iter().zip(wanted) {
                assert!(
                    (found - wanted).abs() < 2.0,
                    "{name}: {found} instead of {wanted}"
                );
            }
            // It is as exact as it was.
            let args = ["-loglevel", "info", "-i"].map(OsString::from);
            let args = args.into_iter().chain([input(&to)]);
            let said = media
                .ffmpeg()
                .ask("looking", args, 9 * SECOND, |_| {})
                .unwrap()
                .stderr;
            let says = |what: &str| said.contains(what);
            assert!(says(&format!("{rate} Hz")), "{name}: {said}");
            if format == AudioFileFormat::Flac {
                assert_eq!(says("s32 (24 bit)"), depth == BitDepth::Bits24, "{said}");
            }
            if format == AudioFileFormat::Wav {
                assert_eq!(says("pcm_s24le"), depth == BitDepth::Bits24, "{said}");
            }
        }
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn an_encoder_that_hangs_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let (media, mut writer) = real();
    writer.patience = 3 * SECOND;
    let (from, to) = (dir.path().join("x.wav"), dir.path().join("y.m4a"));
    let mut command = media.ffmpeg().command();
    command.args(["-f", "lavfi", "-i", CLICKS, "-ac", "1"]);
    assert!(command.arg(&from).status().unwrap().success());
    // With ffmpeg 9.1, this needs the second try. Newer ones may have been repaired.
    let mut ask = ask(&from, None, 3360..7655);
    ask.settings.sound.rate = Some(SampleRate::Hz48000);
    write_whole(&media, &writer, &ask, &to, &mut |_| {});
    assert_eq!(clicks(&media, &to, 4 * SECOND).len(), 4);
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_video_can_be_made_smaller_and_slower_and_be_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let (from, to) = (dir.path().join("x.mkv"), dir.path().join("y.mp4"));
    film(&media, &from, "null", "-c:a aac");
    let mut ask = ask(&from, video(), 1000..5000);
    ask.settings.video.size = Some(CanvasSize::new(33, 25));
    ask.settings.video.rate = Some(FrameRate::FPS_30);
    ask.settings.video.codec = VideoCodec::Hevc;
    ask.settings.sound.rate = Some(SampleRate::Hz44100);
    ask.chapters =
        Some(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=4000\ntitle=Here\n".into());
    // The encoder for this format does not take pictures as small as that, so it is H.264.
    write_whole(&media, &writer, &ask, &to, &mut |_| {});
    let picture = media.probe(&to, &Halt::default()).unwrap().picture.unwrap();
    assert_eq!((picture.width, picture.height), (32, 24));
    assert_eq!(picture.fps, Some(FrameRate::FPS_30));

    fs::remove_file(&to).unwrap();
    // As long as it takes: every picture is there twenty times, large.
    let big = dir.path().join("big.mkv");
    let mut command = media.ffmpeg().command();
    command.args(
        "-f lavfi -i testsrc=s=2560x1440:r=60:d=30 -c:v libx264 -preset ultrafast".split(' '),
    );
    assert!(command.arg(&big).status().unwrap().success());
    let mut ask = WriteAsk {
        file: big.clone(),
        file_end: Some(30 * SECOND),
        length: 30 * SECOND,
        sounds: Vec::new(),
        settings: settings(),
        ..ask
    };
    ask.picture = media.probe(&big, &Halt::default()).unwrap().picture;
    let halt = Halt::default();
    let stop = halt.clone();
    let begun = std::time::Instant::now();
    let mut progress = move |_| stop.set();
    let error = write_file(&media, &writer, &ask, &to, &halt, &mut progress).unwrap_err();
    assert!(matches!(error, RecorderError::Closed), "{error}");
    assert!(begun.elapsed() < 20 * SECOND);
    let left = fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(left, 2, "only the two that were read");
}

/// The picture of a file at this time, with what the edit draws on it, as the player shows it.
fn preview(media: &FfmpegMedia, ask: &WriteAsk, edit: &Edit, millis: u64) -> VideoFrame {
    let picture = ask.picture.unwrap();
    let (rate, whole) = (ask.rate(), CanvasSize::new(picture.width, picture.height));
    let at = rate.time_of(rate.index_at(Duration::from_millis(millis)));
    let wanted = PictureAsk {
        file: ask.file.clone(),
        file_start: ask.file_start,
        origin: Duration::ZERO,
        at,
        rate,
        size: whole,
        use_hardware: false,
    };
    let found = media.pictures(&wanted).unwrap().next().unwrap().unwrap();
    let ask = DrawAsk {
        edit,
        video: ask.edited().unwrap(),
        size: ask.edited().unwrap().canvas(edit),
        length: ask.length,
        at,
    };
    VideoDrawer::new().draw(&ask, &found).unwrap()
}

#[test]
#[ignore = "needs ffmpeg and a font on the system; private: only files it makes itself"]
fn a_text_is_in_the_file_as_it_was_shown() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    for (name, rate) in [("x.mkv", "60"), ("x.mp4", "30000/1001")] {
        let from = dir.path().join(name);
        let mut command = media.ffmpeg().command();
        let source = format!("testsrc2=s=640x360:r={rate}:d=6");
        command.args(["-f", "lavfi", "-i", &source, "-f", "lavfi", "-i", CLICKS]);
        command.args("-c:v libx264 -crf 10 -pix_fmt yuv420p -bf 3 -c:a aac -shortest".split(' '));
        assert!(command.arg(&from).status().unwrap().success());
        let probe = media.probe(&from, &Halt::default()).unwrap();
        let mut ask = ask(&from, probe.picture, 500..5000);
        (ask.file_end, ask.length) = (probe.end, 6 * SECOND);
        ask.chapters = Some(
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=4000\ntitle=Here\n".into(),
        );
        let mut below = TextLayer::new("Game", 2 * SECOND, ask.length);
        (below.text, below.end_ms) = ("Fj\u{e4}ll, two lines\nof it".into(), 3000);
        let mut above = TextLayer::new("Game", SECOND, ask.length);
        above.text = "This one is so long that it has to be broken".into();
        (above.x, above.y, above.height, above.wrap) = (0.3, 0.3, 0.09, 0.4);
        (above.background, above.color) = (None, Rgb::new(255, 220, 0));
        (above.bold, above.end_ms) = (true, 4000);
        Arc::make_mut(&mut ask.edit).texts = vec![below, above];

        let to = dir.path().join(format!("with text {name}"));
        let mut heard = Vec::new();
        write_whole(&media, &writer, &ask, &to, &mut |done| heard.push(done));
        assert!(heard.last().is_some_and(|last| *last > 0.9), "{heard:?}");
        let found = media.probe(&to, &Halt::default()).unwrap();
        assert!(
            found.end.unwrap().abs_diff(4500 * MS) < 50 * MS,
            "{found:?}"
        );
        assert_eq!(found.picture, probe.picture);
        let clicks = clicks(&media, &to, 4 * SECOND);
        assert!((clicks[0] - 500.0).abs() < 3.0, "{clicks:?}");
        let new = WriteAsk {
            file: to.clone(),
            file_end: found.end,
            ..ask.clone()
        };
        let nothing = Edit::default();
        // In the pictures around every change, too: 1000, 2000, 3000 and 4000 ms of the old file.
        let frame = (1000.0 / new.rate().as_f64()).ceil() as u64;
        for old in [600, 1500, 2500, 3500, 4200]
            .into_iter()
            .chain([1000, 2000, 3000, 4000].map(|at| at - frame))
            .chain([1000, 2000, 3000, 4000].map(|at| at + frame))
        {
            let shown = preview(&media, &ask, &ask.edit, old);
            // The new file counts from the start of the trim. Its pictures keep their distance to that.
            let rate = ask.rate();
            let at = rate.time_of(rate.index_at(Duration::from_millis(old)));
            let at = (at - 500 * MS).as_millis() as u64 + 2;
            let saved = preview(&media, &new, &nothing, at);
            let (most, mean) = difference(&shown, &saved);
            assert!(mean < 1.0, "{name} at {old}: {mean}, {most} at most");
            let plain = preview(&media, &ask, &nothing, old);
            let (_, without) = difference(&plain, &saved);
            let has_text = (1000..4000).contains(&old);
            assert_eq!(without > 1.2, has_text, "{name} at {old}: {without}");
            println!(
                "{name} at {old}: {mean:.2} apart, {without:.2} without the texts, {most} at most"
            );
        }
        let names = fs::read_dir(dir.path()).unwrap();
        let names: Vec<_> = names.map(|file| file.unwrap().file_name()).collect();
        assert!(names.len() % 2 == 0, "nothing else is left: {names:?}");
    }
}

#[test]
#[ignore = "needs ffmpeg and a font on the system; private: only files it makes itself"]
fn a_text_on_a_damaged_file_does_not_hide_the_damage() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let (from, to) = (dir.path().join("x.mkv"), dir.path().join("y.mkv"));
    film(&media, &from, "null", "-c:a aac");
    let mut ask = ask(&from, video(), 0..10_000);
    let text = TextLayer::new("Game", SECOND, ask.length);
    Arc::make_mut(&mut ask.edit).texts.push(text);
    let bytes = fs::read(&from).unwrap();
    let mut broken = bytes.clone();
    let half = bytes.len() / 2;
    broken[half..half + 4000].fill(0x55);
    fs::write(&from, &broken).unwrap();
    let write = |halt: &Halt, progress: &mut dyn FnMut(f32)| {
        write_file(&media, &writer, &ask, &to, halt, progress)
    };
    let written = write(&Halt::default(), &mut |_| {}).unwrap();
    assert!(written.damage.is_some());

    // Nobody waits for the other program when it is stopped, or when there is nothing to read.
    fs::remove_file(&to).unwrap();
    fs::write(&from, &bytes).unwrap();
    let halt = Halt::default();
    let stop = halt.clone();
    let error = write(&halt, &mut move |_| stop.set()).unwrap_err();
    assert!(matches!(error, RecorderError::Closed), "{error}");
    fs::write(&from, "no video").unwrap();
    let error = write(&Halt::default(), &mut |_| {}).unwrap_err();
    assert!(matches!(error, RecorderError::Ffmpeg { .. }), "{error}");
    let left = fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(left, 1, "only the one that was read");
}

/// A file with moving colors and the sounds of these filters, for six seconds.
fn colors(media: &FfmpegMedia, file: &Path, sounds: &[&str]) {
    let mut command = media.ffmpeg().command();
    command.args("-f lavfi -i testsrc2=s=640x360:r=60:d=6".split(' '));
    for sound in sounds {
        command.args(["-f", "lavfi", "-i", sound]);
    }
    for n in 0..=sounds.len() {
        command.args(["-map", &n.to_string()]);
    }
    command.args("-c:v libx264 -crf 8 -pix_fmt yuv420p -bf 3 -c:a flac -t 6".split(' '));
    assert!(command.arg(file).status().unwrap().success());
}

/// Every look, the crop and the fades: a saved picture is the one that the player shows, and not the one that was
/// recorded.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn every_change_of_the_picture_is_in_the_file_as_it_was_shown() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let from = dir.path().join("x.mkv");
    colors(&media, &from, &[CLICKS]);
    let probe = media.probe(&from, &Halt::default()).unwrap();
    let track = |change: fn(&mut crate::takes::TrackEdit)| {
        let mut edit = Edit::default();
        edit.change_track("Game", change);
        edit
    };
    let mut all = track(|track| {
        track.look = crate::takes::Look {
            brightness: -0.2,
            contrast: 0.4,
            saturation: 0.3,
            blur: 0.1,
        };
        (track.crop.top, track.crop.right) = (0.2, 0.35);
    });
    (all.fade_in_ms, all.fade_out_ms) = (1000, 1500);
    let mut text = TextLayer::new("Game", SECOND, 6 * SECOND);
    text.y = 0.5;
    all.texts.push(text);
    let fades = Edit {
        fade_in_ms: 1000,
        fade_out_ms: 1500,
        ..Edit::default()
    };
    for (name, mut edit) in [
        ("brighter", track(|track| track.look.brightness = 0.4)),
        ("less contrast", track(|track| track.look.contrast = -0.5)),
        ("gray", track(|track| track.look.saturation = -1.0)),
        ("a little blurred", track(|track| track.look.blur = 0.03)),
        ("blurred", track(|track| track.look.blur = 0.5)),
        (
            "cropped",
            track(|track| (track.crop.left, track.crop.bottom) = (0.1234, 0.31)),
        ),
        (
            "turned",
            track(|track| {
                track.crop.left = 0.25;
                track.turn_by(1);
                track.flip();
            }),
        ),
        ("fades", fades),
        ("all", all),
    ] {
        (edit.start_ms, edit.end_ms) = (500, Some(5500));
        let mut ask = ask(&from, probe.picture, 0..1);
        (ask.file_end, ask.length, ask.edit) = (probe.end, 6 * SECOND, Arc::new(edit));
        let to = dir.path().join(format!("{name}.mkv"));
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        let found = media.probe(&to, &Halt::default()).unwrap();
        let size = ask.edited().unwrap().canvas(&ask.edit);
        let picture = found.picture.unwrap();
        assert_eq!((picture.width, picture.height), (size.width, size.height));
        let clicks = clicks(&media, &to, 5 * SECOND);
        assert!((clicks.last().unwrap() - 4500.0).abs() < 3.0 || name == "fades" || name == "all");
        let new = WriteAsk {
            file: to.clone(),
            file_end: found.end,
            picture: found.picture,
            ..ask.clone()
        };
        for old in [600, 1200, 3000, 4600, 5300] {
            let shown = preview(&media, &ask, &ask.edit, old);
            let rate = ask.rate();
            let at = rate.time_of(rate.index_at(Duration::from_millis(old)));
            let at = (at - 500 * MS).as_millis() as u64 + 2;
            let saved = preview(&media, &new, &Edit::default(), at);
            let (most, mean) = difference(&shown, &saved);
            let mut plain = ask.edit.as_ref().clone();
            plain.change_track("Game", |track| track.look = Default::default());
            (plain.fade_in_ms, plain.fade_out_ms, plain.texts) = (0, 0, Vec::new());
            let (_, without) = difference(&preview(&media, &ask, &plain, old), &saved);
            println!(
                "{name} at {old}: {mean:.2} apart, {most} at most, {without:.2} from the recorded"
            );
            // Between two colors a turned picture has other steps than one that is turned after they are made.
            let bound = if name == "turned" { 1.8 } else { 1.3 };
            assert!(mean < bound, "{name} at {old}: {mean}, {most} at most");
            let is_changed = match name {
                "cropped" | "turned" => false,
                "fades" => old != 3000,
                _ => true,
            };
            // Blurred by half a pixel it is nearly the same, but more so than what the encoder does.
            let least = if name == "a little blurred" { 0.5 } else { 2.0 };
            assert_eq!(without > least, is_changed, "{name} at {old}: {without}");
        }
    }
}

/// A buzz in syllables, some loud and some soft, with a rushing.
const VOICE: &str = "aevalsrc=exprs='(0.02+0.23*lt(mod(t,4),2))*pow(sin(PI*3*t),2)*(sin(2*PI*130*t)+\
                     sin(2*PI*260*t)/2+sin(2*PI*390*t)/3+sin(2*PI*520*t)/4+sin(2*PI*1040*t)/8)+\
                     0.01*(random(0)-0.5)+0.03*sin(2*PI*50*t)':s=48000:d=6,\
                     aformat=channel_layouts=stereo";

fn samples(
    media: &FfmpegMedia,
    file: &Path,
    stream: usize,
    at: Duration,
    frames: usize,
) -> Vec<f32> {
    let sound = SoundInput {
        file: file.to_owned(),
        stream,
        file_start: Duration::ZERO,
        origin: Duration::ZERO,
    };
    let ask = SoundAsk {
        at,
        sounds: vec![sound],
    };
    let mut out = vec![0.0; 2 * frames];
    media.sounds(&ask).unwrap().read(&mut out).unwrap();
    out
}

fn level(samples: &[f32]) -> f32 {
    let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
    10.0 * (sum / samples.len() as f32).max(1e-12).log10()
}

/// What a player plays that was sent to this time, for so many frames. No device is used.
fn played(media: &FfmpegMedia, ask: &WriteAsk, id: &str, at: Duration, frames: usize) -> Vec<f32> {
    use crate::takes::fake::{FakeSound, take};
    use crate::takes::{PlayView, Player, Seek};
    let mut one = take(&[], 1);
    one.length = ask.length;
    one.sounds[0].id = id.to_owned();
    one.sounds[0].parts[0].file.clone_from(&ask.file);
    let sound = FakeSound::default();
    let media = Arc::new(media.clone());
    let player = Player::open(media, Arc::new(one), sound.maker(), Box::new(|_| {})).unwrap();
    player.set_view(PlayView::default());
    player.set_edit(ask.edit.clone());
    player.seek(at, Seek::Exact);
    player.play();
    let end = Instant::now() + 60 * SECOND;
    while sound.heard().len() < 2 * frames {
        assert!(Instant::now() < end, "nothing is heard");
        sound.advance(20 * MS);
        std::thread::sleep(MS);
    }
    let mut heard = sound.heard();
    heard.truncate(2 * frames);
    player.close();
    heard
}

/// Every effect on a sound: what is in the file is what a player plays that begins anywhere.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn every_change_of_a_sound_is_in_the_file_as_it_was_heard() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let from = dir.path().join("x.wav");
    let mut command = media.ffmpeg().command();
    command.args(["-f", "lavfi", "-i", VOICE, "-c:a", "pcm_f32le"]);
    assert!(command.arg(&from).status().unwrap().success());
    let track = |change: fn(&mut crate::takes::SoundEdit)| {
        let mut edit = Edit::default();
        edit.change_track("Game/0", |track| change(&mut track.sound));
        edit
    };
    let mut all = track(|sound| {
        (sound.reduce_noise, sound.even_volume, sound.volume_db) = (true, true, 6.0);
    });
    (all.fade_in_ms, all.fade_out_ms) = (500, 700);
    let raw = samples(&media, &from, 0, SECOND, 48_000 * 4);
    for (name, mut edit, by) in [
        ("softer", track(|sound| sound.volume_db = -9.0), Some(-9.0)),
        ("louder", track(|sound| sound.volume_db = 5.0), Some(5.0)),
        ("silent", track(|sound| sound.volume_db = -60.0), None),
        (
            "without noise",
            track(|sound| sound.reduce_noise = true),
            None,
        ),
        ("even", track(|sound| sound.even_volume = true), None),
        ("all", all, None),
    ] {
        (edit.start_ms, edit.end_ms) = (1000, Some(5000));
        let mut ask = ask(&from, None, 0..1);
        (ask.length, ask.file_end, ask.edit) = (6 * SECOND, Some(6 * SECOND), Arc::new(edit));
        let to = dir.path().join(format!("{name}.wav"));
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        let end = media.probe(&to, &Halt::default()).unwrap().end.unwrap();
        assert!(end.abs_diff(4 * SECOND) < 2 * MS, "{name} ends at {end:?}");
        let saved = samples(&media, &to, 0, Duration::ZERO, 48_000 * 4);
        if let Some(by) = by {
            let found = level(&saved) - level(&raw);
            assert!(
                (found - by).abs() < 0.1,
                "{name}: {found} dB instead of {by}"
            );
        }
        for start in [0, 700, 2345] {
            let at = SECOND + start * MS;
            let heard = played(&media, &ask, "Game/0", at, 48_000);
            let own = &saved[2 * 48 * start as usize..][..2 * 48_000];
            // The player begins softly, so that it does not click.
            let (heard, own) = (&heard[4800..], &own[4800..]);
            let apart: Vec<f32> = heard.iter().zip(own).map(|(a, b)| a - b).collect();
            println!(
                "{name} from {start}: {:.1} dB, {:.1} dB apart",
                level(own),
                level(&apart)
            );
            // What the network against noise remembers from before.
            let least = if name == "without noise" || name == "all" {
                25.0
            } else {
                60.0
            };
            let limit = (level(&saved) - least).max(-90.0);
            assert!(
                level(&apart) < limit,
                "{name} from {start}: {}",
                level(&apart)
            );
        }
    }
}

/// Encodes a sound of these filters as this format, with 192 kbit/s if there is loss.
fn sound_file(media: &FfmpegMedia, file: &Path, source: &str, more: &str) {
    let format = sound_format(&extension_of(file));
    let mut command = media.ffmpeg().command();
    command.args(["-f", "lavfi", "-i", source]);
    command.args(format.codec_args(192, BitDepth::Bits24));
    command.args(more.split_whitespace());
    command.args(format.container_args());
    assert!(command.arg(file).status().unwrap().success());
}

/// A decoder that begins at the cut has the first samples wrong. Neither the file nor the player may have them so.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn the_first_samples_after_a_cut_are_right_in_every_format() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    for format in AudioFileFormat::ALL {
        let name = format.extension();
        let from = dir.path().join(format!("x.{name}"));
        sound_file(&media, &from, VOICE, "");
        // Decoded in one go from the start, up to 100 ms after the cut. The voice is loud there.
        let cut = 1100;
        let whole = samples(&media, &from, 0, Duration::ZERO, 48 * (cut + 100));
        let right: Vec<f32> = whole[2 * 48 * cut..]
            .iter()
            .map(|sample| sample / 2.0)
            .collect();
        let mut ask = ask(&from, None, cut as u64..5000);
        ask.file_end = media.probe(&from, &Halt::default()).unwrap().end;
        ask.length = 6 * SECOND;
        let edit = Arc::make_mut(&mut ask.edit);
        edit.change_track("Game/0", |track| track.sound.volume_db = -6.0206);
        // Without loss, so that only the reading counts.
        let to = dir.path().join(format!("{name}.flac"));
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        let saved = samples(&media, &to, 0, Duration::ZERO, 48 * 100);
        let heard = played(&media, &ask, "Game/0", cut as u32 * MS, 48 * 100);
        for (who, found, skip) in [("saved", saved, 0), ("played", heard, 10)] {
            // The player begins softly, so that it does not click.
            let from = 2 * 48 * skip;
            let apart = found[from..].iter().zip(&right[from..]);
            let apart: Vec<f32> = apart.map(|(a, b)| a - b).collect();
            let apart = level(&apart[..2 * 48 * (30 - skip)]);
            let own = level(&right[from..2 * 48 * 30]);
            println!("{name} {who}: {own:.1} dB, {apart:.1} dB apart");
            assert!(apart < own - 50.0, "{name} {who}: {own}, {apart}");
        }
    }
}

/// A volume or a fade leaves the rate and the channels as they are, and a single channel as loud as it should be.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_changed_sound_keeps_its_rate_and_its_channels() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let tone = "sine=440:sample_rate=44100:duration=4,volume=2";
    let loudness = |file: &Path| {
        let mut command = media.ffmpeg().command();
        command.args(["-loglevel", "error", "-i"]).arg(file);
        // As it is in the file, whatever its channels.
        let args = "-af atrim=start=1:end=2 -f f32le pipe:1";
        let out = command.args(args.split(' ')).output().unwrap().stdout;
        let all: Vec<f32> = (out.as_chunks::<4>().0.iter())
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect();
        level(&all)
    };
    for (name, rate, channels) in [
        ("a.wav", 44_100, 2),
        ("b.wav", 44_100, 1),
        ("c.flac", 44_100, 1),
        ("d.m4a", 44_100, 2),
        ("e.mp3", 44_100, 1),
        ("f.opus", 48_000, 1),
        ("g.wav", 96_000, 2),
    ] {
        let from = dir.path().join(name);
        sound_file(&media, &from, tone, &format!("-ar {rate} -ac {channels}"));
        for (db, fades) in [(-6.0, 0), (0.0, 500), (3.0, 0)] {
            let mut ask = ask(&from, None, 0..1);
            let edit = Arc::make_mut(&mut ask.edit);
            (edit.end_ms, edit.fade_in_ms) = (None, fades);
            edit.change_track("Game/0", |track| track.sound.volume_db = db);
            (ask.length, ask.file_end) = (4 * SECOND, Some(4 * SECOND));
            let to = dir.path().join(format!("new {name}"));
            write_whole(&media, &writer, &ask, &to, &mut |_| {});
            let said = writer.describe(&to).unwrap();
            let wanted = SoundFormat { rate, channels };
            assert_eq!(SoundFormat::all(&said), [wanted], "{name}: {said}");
            let louder = loudness(&to) - loudness(&from);
            // Every time LAME encodes a sound it is a quarter of a decibel softer, whoever asks.
            let least = if name.ends_with("mp3") { 0.4 } else { 0.2 };
            assert!((louder - db).abs() < least, "{name}: {louder} dB, not {db}");
        }
        // Too loud for one channel, but not for two: it is held back instead of being cut off.
        if channels == 1 {
            let mut ask = ask(&from, None, 0..4000);
            (ask.length, ask.file_end) = (4 * SECOND, Some(4 * SECOND));
            let edit = Arc::make_mut(&mut ask.edit);
            edit.change_track("Game/0", |track| track.sound.volume_db = 12.0);
            let to = dir.path().join("loud.wav");
            write_whole(&media, &writer, &ask, &to, &mut |_| {});
            // A sine is 3 dB below its peak, and one that is cut off is not.
            let found = loudness(&to);
            assert!((found + 3.2).abs() < 0.2, "{name}: {found}");
        }
    }
}

/// One that ends before the time it says, and of which ffmpeg does not complain, is not saved as if it were whole,
/// whether it has effects or not.
#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_sound_that_ends_too_early_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    for name in ["x.wav", "x.flac", "x.ogg", "x.m4a", "x.mp3"] {
        let (from, to) = (
            dir.path().join(name),
            dir.path().join(format!("new {name}")),
        );
        sound_file(&media, &from, VOICE, "");
        let mut ask = ask(&from, None, 0..1);
        // It has six seconds.
        (ask.length, ask.file_end) = (8 * SECOND, Some(8 * SECOND));
        for change in [
            Edit::default(),
            Edit {
                fade_out_ms: 500,
                ..Edit::default()
            },
        ] {
            let mut change = change;
            (change.start_ms, change.end_ms) = (1000, None);
            ask.edit = Arc::new(change);
            let halt = Halt::default();
            let error = write_file(&media, &writer, &ask, &to, &halt, &mut |_| {}).unwrap_err();
            assert!(
                matches!(error, RecorderError::BadFile { .. }),
                "{name}: {error}"
            );
            assert!(!to.exists());
        }
    }
}

/// The packets of the pictures, or of a sound, as a number.
fn packets(media: &FfmpegMedia, file: &Path, stream: &str) -> String {
    let mut command = media.ffmpeg().command();
    command.arg("-i").arg(file);
    command.args(["-map", stream, "-c", "copy", "-f", "streamhash", "-"]);
    String::from_utf8(command.output().unwrap().stdout).unwrap()
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_sound_in_a_video_is_changed_and_the_pictures_stay() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    for name in ["x.mkv", "x.mp4"] {
        let from = dir.path().join(name);
        colors(&media, &from, &[CLICKS, VOICE]);
        let probe = media.probe(&from, &Halt::default()).unwrap();
        let mut ask = ask(&from, probe.picture, 0..6000);
        (ask.file_end, ask.length) = (probe.end, 6 * SECOND);
        ask.sounds.push(kept(1));
        ask.chapters = Some(
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=4000\ntitle=Here\n".into(),
        );
        let edit = Arc::make_mut(&mut ask.edit);
        edit.end_ms = None;
        edit.change_track("Game/1", |track| track.sound.volume_db = -6.0);
        assert_eq!(ask.way(), Way::EncodeSounds);
        let to = dir.path().join(format!("new {name}"));
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        let same = |stream| packets(&media, &from, stream) == packets(&media, &to, stream);
        assert!(same("0:v:0") && same("0:a:0") && !same("0:a:1"), "{name}");
        let of = |file, n| level(&samples(&media, file, n, SECOND, 48_000 * 4));
        assert!((of(&to, 1) - of(&from, 1) + 6.0).abs() < 0.2, "{name}");

        // With a cut, both are made again, and still belong together.
        let edit = Arc::make_mut(&mut ask.edit);
        (edit.start_ms, edit.end_ms) = (1500, Some(5500));
        edit.change_track("Game/0", |track| track.sound.volume_db = -6.0);
        edit.change_track("Game", |track| track.look.saturation = -1.0);
        assert_eq!(ask.way(), Way::Encode);
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        let found = clicks(&media, &to, 4 * SECOND);
        let wanted = [500.0, 1500.0, 2500.0, 3500.0];
        assert_eq!(found.len(), 4, "{name}: {found:?}");
        for (found, wanted) in found.iter().zip(wanted) {
            assert!((found - wanted).abs() < 2.0, "{name}: {found}");
        }
        let left = fs::read_dir(dir.path()).unwrap().count();
        assert!(left.is_multiple_of(2), "nothing else is left");
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_changed_sound_that_came_later_still_does() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let (from, late) = (dir.path().join("x.mkv"), dir.path().join("late.mkv"));
    colors(&media, &from, &[CLICKS]);
    let mut command = media.ffmpeg().command();
    command
        .args(["-itsoffset", "5", "-copyts", "-i"])
        .arg(&from);
    command.args("-map 0 -c copy".split(' ')).arg(&late);
    assert!(command.status().unwrap().success());
    let probe = media.probe(&late, &Halt::default()).unwrap();
    let mut ask = ask(&late, probe.picture, 3000..20_000);
    (ask.file_start, ask.file_end, ask.length) = (5 * SECOND, probe.end, 20 * SECOND);
    let edit = Arc::make_mut(&mut ask.edit);
    edit.change_track("Game/0", |track| track.sound.volume_db = 2.0);
    let to = dir.path().join("y.mkv");
    // Its sound begins two seconds after the start, whether the pictures are copied or drawn on.
    for contrast in [0.0, 0.5] {
        let edit = Arc::make_mut(&mut ask.edit);
        edit.change_track("Game", |track| track.look.contrast = contrast);
        let way = if contrast == 0.0 {
            Way::EncodeSounds
        } else {
            Way::Encode
        };
        assert_eq!(ask.way(), way);
        write_whole(&media, &writer, &ask, &to, &mut |_| {});
        let found = clicks(&media, &to, 5 * SECOND);
        assert!((found[0] - 2000.0).abs() < 3.0, "{way:?}: {found:?}");
        assert!((found[1] - 3000.0).abs() < 3.0, "{way:?}: {found:?}");
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn effects_on_a_damaged_sound_do_not_hide_the_damage() {
    let dir = tempfile::tempdir().unwrap();
    let (media, writer) = real();
    let (from, to) = (dir.path().join("x.flac"), dir.path().join("y.flac"));
    let mut command = media.ffmpeg().command();
    command.args(["-f", "lavfi", "-i", VOICE]);
    assert!(command.arg(&from).status().unwrap().success());
    let mut bytes = fs::read(&from).unwrap();
    let half = bytes.len() / 2;
    bytes[half..half + 4000].fill(0x55);
    fs::write(&from, &bytes).unwrap();
    let mut ask = ask(&from, None, 0..6000);
    (ask.length, ask.file_end) = (6 * SECOND, Some(6 * SECOND));
    let edit = Arc::make_mut(&mut ask.edit);
    edit.change_track("Game/0", |track| track.sound.reduce_noise = true);
    let write = |halt: &Halt, progress: &mut dyn FnMut(f32)| {
        write_file(&media, &writer, &ask, &to, halt, progress)
    };
    let written = write(&Halt::default(), &mut |_| {}).unwrap();
    assert!(written.damage.is_some());
    fs::remove_file(&to).unwrap();
    fs::write(&from, "no sound").unwrap();
    let error = write(&Halt::default(), &mut |_| {}).unwrap_err();
    assert!(matches!(error, RecorderError::Ffmpeg { .. }), "{error}");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
