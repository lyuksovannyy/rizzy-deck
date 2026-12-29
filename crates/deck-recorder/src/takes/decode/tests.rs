use super::*;
use crate::encoder::{AudioCodec, AudioFileFormat, BitDepth, SampleRate};
use crate::takes::Take;
use crate::takes::fake::{FakeFile, FakeMedia, picture_number};
use crate::takes::media::SoundInput;

const SECOND: Duration = Duration::from_secs(1);
const SIZE: CanvasSize = CanvasSize::new(64, 48);

fn text(args: Vec<OsString>) -> String {
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    args.join(" ")
}

fn ask(file: impl Into<PathBuf>, at: Duration) -> PictureAsk {
    PictureAsk {
        file: file.into(),
        file_start: Duration::ZERO,
        origin: Duration::ZERO,
        at,
        rate: FrameRate::FPS_60,
        size: SIZE,
        use_hardware: false,
    }
}

#[test]
fn pictures_are_asked_from_the_key_frame_before() {
    let mut ask = ask("/a b/x.mkv", 3 * SECOND + SECOND / 60);
    assert_eq!(
        text(picture_args(&ask, ask.at, Some(ask.at), false)),
        "-threads 4 -noaccurate_seek -seek_timestamp 1 -ss 3.016666 -copyts \
         -protocol_whitelist file,pipe \
         -format_whitelist mov,matroska,avi,flv,asf,ogg,mpegts,mpeg,mpegvideo,mp3,aac,flac,wav,w64,aiff,gif -i file:/a b/x.mkv \
         -map 0:V:0 -an -sn -vf settb=AVTB,setpts='max(PTS-1000,3016166)',\
         tpad=stop=1:stop_mode=clone,fps=60:start_time=3.016666:round=up,\
         scale=64:48:out_color_matrix=bt709:out_range=tv,format=nv12 -f rawvideo pipe:1"
    );
    let from = Some(ask.at);
    ask.use_hardware = true;
    assert!(text(picture_args(&ask, ask.at, from, true)).starts_with("-hwaccel auto -noaccurate"));
    // It failed before.
    assert!(text(picture_args(&ask, ask.at, from, false)).starts_with("-noaccurate"));
    // Nothing is looked for at the start of a file.
    ask.rate = FrameRate::new(30_000, 1001).unwrap();
    let start = text(picture_args(&ask, Duration::ZERO, None, false));
    assert!(start.starts_with("-copyts -protocol"), "{start}");
    assert!(start.contains("fps=30000/1001:start_time=0.000000"));
    // The time to go to is that in the file, and all others are those of the take.
    ask.origin = 100 * SECOND;
    let media = FfmpegMedia::new(Ffmpeg::fake("9.1"));
    let from = media.before_key(&ask, ask.at);
    assert_eq!(from, Some(103 * SECOND + SECOND / 60));
    assert_eq!(media.before_key(&ask, Duration::ZERO), None);
    let args = text(picture_args(&ask, ask.at, from, false));
    let wanted = "gif -itsoffset -100.000000 -i";
    assert!(
        args.contains("-ss 103.016666 -copyts -protocol")
            && args.contains(wanted)
            && args.contains("start_time=3.016666"),
        "{args}"
    );
}

#[test]
fn a_name_is_no_pattern() {
    let dir = tempfile::tempdir().unwrap();
    let opened = |name: &str, contents: &[u8]| {
        let file = dir.path().join(name);
        std::fs::write(&file, contents).unwrap();
        let args = text(open_args(&file, Duration::ZERO).collect());
        args.split_once("gif ")
            .unwrap()
            .1
            .split_once("-i ")
            .unwrap()
            .0
            .to_owned()
    };
    let film = b"\0\0\0\x18ftypisom\0\0\0\0";
    assert_eq!(opened("a%03d.jpg", film), "-f mov ");
    assert_eq!(opened("a%d.png", b"\x1a\x45\xdf\xa3"), "-f matroska ");
    assert_eq!(opened("50 %.mp4", b"?"), "");
    assert_eq!(opened("a.jpg", film), "");
}

#[test]
fn sounds_are_merged_and_begin_on_the_frame() {
    let sound = |file: &str, stream, file_start| SoundInput {
        file: file.into(),
        stream,
        file_start,
        origin: Duration::ZERO,
    };
    let mut ask = SoundAsk {
        at: 5 * SECOND / 2,
        sounds: vec![
            sound("a.flac", 0, Duration::ZERO),
            sound("b.mkv", 2, 2 * SECOND),
        ],
    };
    assert_eq!(
        text(sound_args(&ask, WARM_UP, true)),
        "-noaccurate_seek -seek_timestamp 1 -ss 1.500000 -vn \
         -protocol_whitelist file,pipe \
         -format_whitelist mov,matroska,avi,flv,asf,ogg,mpegts,mpeg,mpegvideo,mp3,aac,flac,wav,w64,aiff,gif -i file:a.flac -vn \
         -protocol_whitelist file,pipe \
         -format_whitelist mov,matroska,avi,flv,asf,ogg,mpegts,mpeg,mpegvideo,mp3,aac,flac,wav,w64,aiff,gif -i file:b.mkv \
         -copyts -filter_complex \
         [0:a:0]aresample=48000,aresample=async=1:first_pts=120000,\
         aformat=sample_fmts=flt:channel_layouts=stereo,apad[a0];\
         [1:a:2]aresample=48000,aresample=async=1:first_pts=120000,\
         aformat=sample_fmts=flt:channel_layouts=stereo,apad[a1];\
         [a0][a1]amerge=inputs=2[o] -map [o] -f f32le pipe:1"
    );
    ask.sounds.truncate(1);
    assert!(text(sound_args(&ask, WARM_UP, true)).contains("[a0]anull[o]"));
    assert!(!text(sound_args(&ask, WARM_UP, false)).contains("apad"));
    ask.sounds = vec![sound("a.flac", 0, Duration::ZERO); 32];
    assert!(text(sound_args(&ask, WARM_UP, true)).contains("[a30][a31]amerge=inputs=32[o]"));
}

#[test]
fn small_pictures_far_apart_are_looked_up() {
    let ask = KeyAsk {
        file: "x.mkv".into(),
        file_start: Duration::ZERO,
        origin: Duration::ZERO,
        every: 60 * SECOND,
        size: SIZE,
    };
    let all = text(key_args(&ask));
    assert!(all.starts_with("-skip_frame nokey -copyts -protocol"));
    assert!(all.contains("fps=1/60.000000:start_time=0:round=up"));
    let some = text(lookup_args(&ask, &[Duration::ZERO, 60 * SECOND], false));
    let second =
        "-skip_frame nokey -threads 1 -noaccurate_seek -seek_timestamp 1 -ss 60.140000 -pro";
    assert!(
        some.starts_with("-skip_frame nokey -threads 1 -protocol") && some.contains(second),
        "{some}"
    );
    assert!(some.contains("[v0][v1]concat=n=2:v=1:a=0[o]"));
}

#[test]
fn what_ffmpeg_says_about_files() {
    let split = "\
Input #0, matroska,webm, from 'file:/a/stream.mkv':
  Metadata:
    ENCODER         : Lavf62.3.100
  Duration: 00:00:15.55, start: 5.000000, bitrate: 4693 kb/s
  Stream #0:0(eng): Video: hevc (Main), yuv420p(tv, bt709), 3440x1440 [SAR 1:1 DAR 43:18], 60 fps
    Metadata:
      DURATION        : 00:00:15.546000000
  Stream #0:1: Audio: flac, 48000 Hz, stereo, s16 (default)
  Stream #0:2: Audio: opus, 48000 Hz, stereo, fltp
Stream mapping:
  Stream #0:0 -> #0:0 (hevc (native) -> rawvideo (native))
Output #0, framecrc, to 'pipe:1':
  Stream #0:0(eng): Video: rawvideo";
    let said = Said::of(split).unwrap();
    let end = Some(Duration::from_millis(15_550));
    assert_eq!(
        (said.has_video, said.about.sounds.len(), said.end),
        (true, 2, end)
    );
    let format = |rate, channels| SoundFormat { rate, channels };
    assert_eq!(SoundFormat::all(split), [format(48_000, 2); 2]);
    let others = "Stream #0:0(eng): Audio: pcm_s16le ([1][0][0][0] / 0x0001), 44100 Hz, mono, s16\n\
                  Stream #0:1: Audio: aac (LC), 96000 Hz, 5.1, fltp\n  Stream #0:2: Audio: aac";
    let wanted = [format(44_100, 1), format(96_000, 2), format(48_000, 2)];
    assert_eq!(SoundFormat::all(others), wanted);

    let mp4 = "Input #0, mov,mp4,m4a, from 'x':\n  Duration: 01:00:10.00, start: 2.500000, bitrate: 1\n  \
               Stream #0:0: Audio: aac\n  Stream #0:1: Video: png, 1x1 (attached pic)";
    let said = Said::of(mp4).unwrap();
    let end = Some(Duration::from_millis(3_612_500));
    assert_eq!(
        (said.has_video, said.about.sounds.len(), said.end),
        (false, 1, end)
    );

    let cut = "Input #0, matroska,webm, from 'x':\n  Duration: N/A, start: 0.000000, bitrate: N/A";
    assert_eq!(Said::of(cut).unwrap().end, None);
    assert_eq!(
        Said::of("x: Invalid data found when processing input"),
        None
    );
}

#[test]
fn what_files_say_about_themselves() {
    let film = "\
Input #0, mpegts, from 'file:/a/matroska, from 'x.ts':
  Metadata:
    title           : The Lake: a film
    comment         : title : no
                    : title : neither
  Duration: 00:00:12.02, start: 101.378667, bitrate: 167 kb/s
  Chapters:
    Chapter #0:0: start 0.000000, end 5.000000
      Metadata:
        title           : Intro
  Program 1
    Metadata:
      title           : Channel 1
  Stream #0:0[0x100]: Video: hevc (Main 10), yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 160x120, 25 fps
    Metadata:
      title           : Pictures
  Stream #0:1[0x101](eng): Audio: aac (LC), 48000 Hz, mono, fltp, 71 kb/s, start 101.378667
  Stream #0:2[0x102](ger): Audio: aac (LC), 48000 Hz, mono, fltp (default)
    Metadata:
      title           : Commentary
      handler_name    : x
  Stream #0:3(und): Audio: aac
  Stream #0:4: Subtitle: subrip
    Metadata:
      title           : Below
Stream mapping:";
    let said = Said::of(film).unwrap();
    // The name of the file says nothing about its format.
    assert_eq!(said.end, Some(Duration::from_micros(113_398_667)));
    assert!(said.about.is_rough && said.has_video && said.about.is_hdr);
    assert_eq!(said.about.title.as_deref(), Some("The Lake: a film"));
    let sound = |title: Option<&str>, language: Option<&str>, is_default| AboutSound {
        title: title.map(Into::into),
        language: language.map(Into::into),
        is_default,
    };
    let sounds = [
        sound(None, Some("eng"), false),
        sound(Some("Commentary"), Some("ger"), true),
        sound(None, None, false),
    ];
    assert_eq!(said.about.sounds, sounds);

    let song = "Input #0, ogg, from 'x':\n  Duration: 00:00:12.00, start: 0.000000, bitrate: 18 kb/s\n  \
                Stream #0:0: Audio: vorbis, 48000 Hz, mono, fltp, 80 kb/s\n    Metadata:\n      \
                TITLE           : Waves\n      ARTIST          : Somebody";
    let said = Said::of(song).unwrap();
    let about = (said.about.title.as_deref(), said.about.artist.as_deref());
    assert_eq!(about, (Some("Waves"), Some("Somebody")));
    assert!(!said.about.is_rough);

    for line in [
        "[vist#0:0/hevc @ 0x55] Decoding requested, but no decoder found for: hevc\nError",
        "Decoder (codec hevc) not found for input stream #0:0",
    ] {
        assert_eq!(missing_decoder(line).as_deref(), Some("hevc"));
    }
    assert_eq!(missing_decoder("[hevc @ 0x55] no picture"), None);
}

#[test]
fn where_files_of_others_begin() {
    let shown = "[Parsed_showinfo_0 @ 0x7f] config in time_base: 1/90000, frame_rate: 25/1\n\
                 [Parsed_showinfo_0 @ 0x7f] n:   0 pts:9126000 pts_time:101.4   duration:   3600\n\
                 [Parsed_showinfo_0 @ 0x7f] n:   1 pts:9129600 pts_time:101.44  duration:   3600";
    let first = first_time(shown);
    assert_eq!(first, Some(Duration::from_millis(101_400)));
    assert_eq!(
        first_time("[Parsed_showinfo_0 @ 0x7f] n:   0 pts:NOPTS pts_time:NOPTS "),
        None
    );
    let header = Duration::from_micros(101_378_667);
    assert_eq!(start_of(header, first), first.unwrap());
    // It is heard long before it is seen.
    assert_eq!(start_of(90 * SECOND, first), 90 * SECOND);
    assert_eq!(start_of(header, None), header);
    assert_eq!(start_of(Duration::from_millis(23), None), Duration::ZERO);

    let square = |shape| with_square_pixels(720, 576, shape);
    assert_eq!(square(Some((64, 45))), (1024, 576));
    assert_eq!(square(Some((3, 4))), (720, 768));
    for shape in [None, Some((1, 1)), Some((0, 1)), Some((1, 900))] {
        assert_eq!(square(shape), (720, 576));
    }
}

#[test]
fn the_key_frame_before_a_time() {
    let list = "#tb 0: 1/90000\n#codec_id 0: h264\n\
                0, 9478800, 9486000, 3600, 1983, 0xd1, S=1, MPEGTS Stream ID, 1, 0x00e000e0\n\
                0, 9482400, 9500400, 3600,   83, 0xd2, F=0x0, S=1, MPEGTS Stream ID, 1, 0x00e0\n\
                0, 9568800, 9576000, 3600, 1982, 0x57, F=0x5\n\
                0, 9572400, 9579600, 3600, 1982, 0x57, F=0x4";
    let key = |at| last_key(list, Duration::from_micros(at)).map(|at| at.as_micros());
    assert_eq!(key(105_398_000), None);
    assert_eq!(key(105_400_000), Some(105_320_000));
    assert_eq!(key(106_399_998), Some(106_320_000));
}

#[test]
fn sizes_rates_and_the_last_packet() {
    let size = |text| {
        let found = first_picture(text)?;
        Some((found.width, found.height, found.fps.map(FrameRate::as_f64)))
    };
    let found = size("#software: x\n#tb 0: 1/60\n#dimensions 0: 3440x1440\n0, 0, 0, 1, 9, 0x0");
    assert_eq!(found, Some((3440, 1440, Some(60.0))));
    // A rate that nobody records is that of the timestamps.
    let found = size("#tb 0: 1/1000\n#dimensions 0: 640x360");
    assert_eq!(found, Some((640, 360, None)));
    assert_eq!(size("#tb 0: 1/60"), None);

    let packets = "#tb 0: 1/1000\n#dimensions 0: 640x360\n#tb 1: 1/48000\n\
                   1,      0,      0,   96000,  356, 0x0\n\
                   0,   1500,   1533,      17, 7228, 0x9, F=0x0\n\
                   0,   1517,   1500,      17, 7228, 0x9, F=0x0";
    assert_eq!(last_packet(packets), Some(2 * SECOND));
    assert_eq!(last_packet("#tb 0: 1/1000"), None);
}

// The tests below run ffmpeg on files that they make themselves in a temporary folder. They touch no
// device and nothing of the user.

fn media() -> FfmpegMedia {
    FfmpegMedia::new(Ffmpeg::locate(None).unwrap())
}

/// Encodes pictures that say their number, `count` of them at 60 per second, with a filter that moves them
/// in time.
fn numbered(media: &FfmpegMedia, file: &Path, count: u32, filter: &str, key_every: u32) {
    let made = FakeMedia::default();
    let end = FrameRate::FPS_60.time_of(count.into());
    made.add(
        "/x",
        FakeFile {
            end,
            ..FakeFile::video(64, 48)
        },
    );
    let mut pictures = made.pictures(&ask("/x", Duration::ZERO)).unwrap();
    let mut command = media.ffmpeg.command();
    let input = "-f rawvideo -pix_fmt nv12 -s 64x48 -r 60 -i pipe:0";
    let output = "-fps_mode passthrough -copyts -c:v libx264 -qp 10 -sc_threshold 0 -g";
    command.args(input.split(' ')).args(["-vf", filter]);
    command
        .args(output.split(' '))
        .arg(key_every.to_string())
        .arg(file);
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    while let Some(picture) = pictures.next().unwrap() {
        pipe.write_all(picture.data()).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success());
}

fn read(media: &FfmpegMedia, ask: &PictureAsk, most: usize) -> Vec<Option<u16>> {
    let mut stream = media.pictures(ask).unwrap();
    let mut found = Vec::new();
    while found.len() < most
        && let Some(picture) = stream.next().unwrap()
    {
        let index = ask.rate.nearest(ask.at) + found.len() as u64;
        assert_eq!(picture.pts(), ask.rate.time_of(index));
        found.push(picture_number(&picture));
    }
    found
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn every_picture_is_shown_once_in_a_file_with_a_steady_rate() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    for name in ["x.mkv", "x.mp4"] {
        let file = dir.path().join(name);
        numbered(&media, &file, 300, "null", 120);
        let probe = media.probe(&file, &Halt::default()).unwrap();
        let picture = probe.picture.unwrap();
        assert_eq!((picture.width, picture.height), (64, 48));
        assert_eq!(picture.fps, Some(FrameRate::FPS_60));
        assert_eq!((probe.sounds, probe.end), (0, Some(5 * SECOND)));
        for first in [0, 1, 2, 59, 119, 120, 121, 200, 299] {
            let ask = ask(&file, FrameRate::FPS_60.time_of(first));
            let wanted: Vec<_> = (first as u16..300).map(Some).collect();
            let mut found = read(&media, &ask, 1000);
            // The last one may come twice, for the time until the end of the file.
            found.dedup();
            assert_eq!(found, wanted, "{name} from {first}");
        }
        // Behind the end there is the last one.
        assert_eq!(read(&media, &ask(&file, 8 * SECOND), 9), [Some(299)]);
        // Half of them.
        let mut half = ask(&file, SECOND);
        half.rate = FrameRate::FPS_30;
        assert_eq!(read(&media, &half, 3), [60, 62, 64].map(Some));
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_picture_that_is_held_is_found_from_within() {
    let dir = tempfile::tempdir().unwrap();
    let (media, file) = (media(), dir.path().join("x.mkv"));
    // One second, then nothing for two seconds, then 20 a second.
    numbered(
        &media,
        &file,
        120,
        "setpts=if(lt(N\\,60)\\,N\\,180+3*(N-60))",
        30,
    );
    let at = |ms| {
        let at = FrameRate::FPS_60.time_of(FrameRate::FPS_60.nearest(Duration::from_millis(ms)));
        read(&media, &ask(&file, at), 1)[0].unwrap()
    };
    let found = [500, 1000, 1500, 2950, 3000, 3017, 3050, 4000].map(at);
    assert_eq!(found, [30, 59, 59, 59, 60, 60, 61, 80]);
    // The same with fewer pictures than there are times in between.
    let mut slow = ask(&file, 2 * SECOND);
    slow.rate = FrameRate::whole(25);
    // At 2.96, 3, 3.04, 3.08 and 3.12 s.
    let found = read(&media, &slow, 29);
    assert_eq!(found[24..], [59, 60, 60, 61, 62].map(Some));
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_file_that_begins_later_is_black_before() {
    let dir = tempfile::tempdir().unwrap();
    let (media, file) = (media(), dir.path().join("x.mkv"));
    numbered(&media, &file, 120, "setpts=PTS+5/TB", 60);
    assert_eq!(
        media.probe(&file, &Halt::default()).unwrap().end,
        Some(7 * SECOND)
    );
    let mut ask = ask(&file, 5 * SECOND - SECOND / 30);
    ask.file_start = 5 * SECOND;
    let found = read(&media, &ask, 5);
    assert_eq!(found, [None, None, Some(0), Some(1), Some(2)]);
    ask.at = 6 * SECOND;
    assert_eq!(read(&media, &ask, 2), [Some(60), Some(61)]);
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn key_pictures_are_the_same_whether_looked_up_or_not() {
    let dir = tempfile::tempdir().unwrap();
    let (media, file) = (media(), dir.path().join("x.mkv"));
    // 70 seconds with a key frame every two.
    numbered(&media, &file, 4200, "null", 120);
    let keys = |every| {
        let mut stream = media
            .key_pictures(&KeyAsk {
                file: file.clone(),
                file_start: Duration::ZERO,
                origin: Duration::ZERO,
                every,
                size: SIZE,
            })
            .unwrap();
        let mut found = Vec::new();
        while let Some(picture) = stream.next().unwrap() {
            assert_eq!(picture.pts(), every * found.len() as u32);
            found.push(picture_number(&picture).unwrap());
        }
        found
    };
    let wanted = |every: u16| -> Vec<u16> {
        (0..70_u16.div_ceil(every))
            .map(|n| n * every / 2 * 120)
            .collect()
    };
    // Without looking them up, there may be none after the last key frame: then that stays on.
    let read = keys(3 * SECOND);
    assert!(read.len() >= 23 && wanted(3).starts_with(&read), "{read:?}");
    assert_eq!(keys(5 * SECOND), wanted(5));
    assert_eq!(keys(7 * SECOND), wanted(7));
}

/// A sound whose samples count up, at the end of `args`.
fn counting(media: &FfmpegMedia, file: &Path, filter: &str) {
    let mut command = media.ffmpeg.command();
    command.args("-f s16le -ar 48000 -ac 2 -i pipe:0 -af".split(' '));
    command.args([filter, "-c:a", "flac"]).arg(file);
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    let samples = (0..48_000 * 4).flat_map(|n: i32| [(n % 30_000) as i16; 2]);
    let bytes: Vec<u8> = samples.flat_map(i16::to_le_bytes).collect();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn sounds_begin_within_half_a_millisecond() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    let (plain, late) = (dir.path().join("a.flac"), dir.path().join("late.mkv"));
    counting(&media, &plain, "anull");
    counting(&media, &late, "asetpts=PTS+2/TB");
    let probe = media.probe(&late, &Halt::default()).unwrap();
    assert_eq!(
        (probe.picture, probe.sounds, probe.end),
        (None, 1, Some(6 * SECOND))
    );
    let input = |file: &Path, start| SoundInput {
        file: file.to_owned(),
        stream: 0,
        file_start: start,
        origin: Duration::ZERO,
    };
    // At the start, in the middle, before the late one, in it and after everything.
    for frame in [0_u64, 64_801, 90_000, 96_000, 144_000, 150_123, 400_000] {
        let ask = SoundAsk {
            at: crate::takes::sound::time_of(frame),
            sounds: vec![input(&plain, Duration::ZERO), input(&late, 2 * SECOND)],
        };
        let mut out = vec![9.0; 4 * 4800];
        media.sounds(&ask).unwrap().read(&mut out).unwrap();
        for (n, samples) in out.as_chunks::<4>().0.iter().enumerate() {
            let now = frame + n as u64;
            let value = |now: Option<u64>| match now {
                Some(now) if now < 48_000 * 4 => (now % 30_000) as f32 / 32_768.0,
                _ => 0.0,
            };
            assert_eq!(samples[..2], [value(Some(now)); 2], "{n} after {frame}");
            // Matroska rounds the time of a packet, so here it may be off by half a millisecond.
            let is_there = (0..=48).any(|off| {
                let late = (now + off).checked_sub(96_000 + 24);
                samples[2..] == [value(late); 2]
            });
            assert!(is_there, "{n} after {frame}: {samples:?}");
        }
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn broken_and_missing_files_say_why() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    let (broken, sound) = (dir.path().join("broken.mkv"), dir.path().join("a.flac"));
    std::fs::write(&broken, [7; 5000]).unwrap();
    counting(&media, &sound, "anull");
    let first = |file: &Path| media.pictures(&ask(file, SECOND)).unwrap().next();
    for file in [&broken, &sound, &dir.path().join("nowhere.mkv")] {
        let error = first(file).unwrap_err().to_string();
        assert!(!error.contains("no error message"), "{error}");
        // It is logged.
        let folder = dir.path().to_str().unwrap();
        assert!(!error.contains(folder), "{error}");
    }
    assert!(media.probe(&broken, &Halt::default()).is_err());
    assert!(
        media
            .probe(&dir.path().join("nowhere.mkv"), &Halt::default())
            .is_err()
    );
    let no_sound = SoundAsk {
        at: Duration::ZERO,
        sounds: vec![SoundInput {
            file: broken,
            stream: 0,
            file_start: Duration::ZERO,
            origin: Duration::ZERO,
        }],
    };
    let mut stream = media.sounds(&no_sound).unwrap();
    assert!(stream.read(&mut [0.0; 960]).is_err());
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_file_that_was_cut_off_is_measured_and_a_full_pipe_can_be_left() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    let (whole, cut) = (dir.path().join("whole.mkv"), dir.path().join("cut.mkv"));
    numbered(&media, &whole, 600, "null", 60);
    // As it is while it is written: without its length, which comes last.
    let mut command = media.ffmpeg.command();
    command
        .arg("-i")
        .arg(&whole)
        .args("-c copy -live 1 -f matroska pipe:1".split(' '));
    let output = command.output().unwrap();
    std::fs::write(&cut, &output.stdout[..output.stdout.len() / 2]).unwrap();
    let end = media.probe(&cut, &Halt::default()).unwrap().end.unwrap();
    assert!(end > 3 * SECOND && end < 7 * SECOND, "{end:?}");

    let mut stream = media.pictures(&ask(&whole, Duration::ZERO)).unwrap();
    stream.next().unwrap();
    let stopper = stream.stopper();
    std::thread::sleep(Duration::from_millis(100));
    drop(stream);
    stopper.stop();
    let mut stream = media.pictures(&ask(&whole, Duration::ZERO)).unwrap();
    stream.stopper().stop();
    while stream.next().unwrap().is_some() {}
}

/// Three seconds of a tone, silent until the second one, encoded with `args`. In a video if there are
/// `pictures`.
fn tone(media: &FfmpegMedia, file: &Path, pictures: bool, args: &[String]) {
    let mut command = media.ffmpeg.command();
    let sound = "sine=440:sample_rate=48000:duration=3,volume=0:enable='lt(t,1)'";
    command.args(["-f", "lavfi", "-i", sound]);
    if pictures {
        let video = "testsrc=size=64x48:rate=30:duration=3";
        command.args(["-f", "lavfi", "-i", video, "-c:v", "libx264"]);
    }
    let output = command.args(args).arg(file).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {said}");
}

/// Reads the tone at several times, as the player does when it plays and when it goes to another time.
#[track_caller]
fn hears_the_tone(media: &FfmpegMedia, file: &Path) {
    let name = file.file_name().unwrap().to_string_lossy();
    let probe = media.probe(file, &Halt::default()).unwrap();
    assert_eq!(probe.sounds, 1, "{name}");
    let end = probe.end.unwrap();
    assert!(
        end.abs_diff(3 * SECOND) < Duration::from_millis(100),
        "{name} ends at {end:?}"
    );
    // The loudest sample of each hundredth of a second from there on.
    let read = |at: Duration, count: usize| -> Vec<f32> {
        let ask = SoundAsk {
            at,
            sounds: vec![SoundInput {
                file: file.to_owned(),
                stream: 0,
                file_start: Duration::ZERO,
                origin: Duration::ZERO,
            }],
        };
        let mut out = vec![9.0; 960 * count];
        media.sounds(&ask).unwrap().read(&mut out).unwrap();
        let loudest = |part: &[f32]| part.iter().fold(0.0, |most: f32, now| most.max(now.abs()));
        out.chunks(960).map(loudest).collect()
    };
    let from_start = read(Duration::ZERO, 250);
    let begins = from_start.iter().position(|level| *level > 0.02);
    let begins = begins.unwrap_or_else(|| panic!("{name} is silent"));
    assert!(
        (96..=104).contains(&begins),
        "{name} begins at {begins}0 ms"
    );
    assert!(
        from_start[110..].iter().all(|level| *level > 0.05),
        "{name} has gaps"
    );
    let within = read(2 * SECOND, 50);
    assert!(
        within[2..].iter().all(|level| *level > 0.05),
        "{name}: {within:?}"
    );
    let before = read(SECOND / 2, 60);
    assert!(
        before[..48].iter().all(|level| *level < 0.02),
        "{name}: {before:?}"
    );
    assert!(before[56] > 0.05, "{name}: {before:?}");
    assert!(
        read(4 * SECOND, 10).iter().all(|level| *level < 0.001),
        "{name}"
    );
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn every_format_of_sound_files_can_be_played() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    for format in AudioFileFormat::ALL {
        for (depth, rate) in [
            (BitDepth::Bits16, SampleRate::Hz44100),
            (BitDepth::Bits24, SampleRate::Hz48000),
        ] {
            let mut args = format.codec_args(160, depth);
            args.extend(["-ar".to_owned(), format.rate(rate).hertz().to_string()]);
            args.extend(format.container_args().iter().map(|arg| (*arg).to_owned()));
            let name = format!("{depth:?} {rate:?}.{}", format.extension());
            let file = dir.path().join(name);
            tone(&media, &file, false, &args);
            hears_the_tone(&media, &file);
            let probe = media.probe(&file, &Halt::default()).unwrap();
            assert_eq!(probe.picture, None);
        }
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn every_sound_in_a_video_can_be_played() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    for codec in AudioCodec::ALL {
        for (extension, container) in [
            ("mkv", "-f matroska"),
            ("mp4", "-strict experimental -f mp4 -movflags +faststart"),
        ] {
            let mut args = codec.args(160, BitDepth::Bits24);
            args.extend(container.split(' ').map(str::to_owned));
            let file = dir.path().join(format!("{}.{extension}", codec.name()));
            tone(&media, &file, true, &args);
            hears_the_tone(&media, &file);
            let mut ask = ask(&file, 2 * SECOND);
            ask.rate = FrameRate::FPS_30;
            let mut pictures = media.pictures(&ask).unwrap();
            assert!(pictures.next().unwrap().is_some(), "{codec:?} {extension}");
        }
    }
}

/// Files as others make them: with these codecs, a key frame every so often, and first timestamps that are not zero.
const OTHERS: &[(&str, &str, u32)] = &[
    ("a.mp4", "-c:v libx264 -c:a aac", 60),
    ("a.mov", "-c:v libx264 -c:a aac -movflags +faststart", 60),
    ("a.mkv", "-c:v libx264 -c:a libopus", 60),
    ("a.webm", "-c:v libvpx-vp9 -b:v 1M -c:a libopus", 60),
    ("a.avi", "-c:v mpeg4 -q:v 2 -c:a libmp3lame", 60),
    ("a.flv", "-c:v flv -q:v 2 -c:a libmp3lame -ar 44100", 60),
    ("a.wmv", "-c:v wmv2 -q:v 2 -c:a wmav2", 60),
    ("a.ts", "-c:v libx264 -c:a aac -output_ts_offset 100", 60),
    (
        "rare.ts",
        "-c:v libx264 -c:a aac -output_ts_offset 100",
        600,
    ),
    ("a.mpg", "-c:v mpeg2video -q:v 2 -c:a mp2", 30),
    ("rare.mpg", "-c:v mpeg2video -q:v 2 -c:a mp2", 600),
    (
        "late.mkv",
        "-c:v libx264 -c:a libopus -output_ts_offset 7",
        60,
    ),
];

/// Ten seconds of numbered pictures, with a tone from the fifth second on.
fn of_others(media: &FfmpegMedia, file: &Path, args: &str, key_every: u32) {
    let made = FakeMedia::default();
    made.add("/x", FakeFile::video(64, 48));
    let mut pictures = made.pictures(&ask("/x", Duration::ZERO)).unwrap();
    let mut command = media.ffmpeg.command();
    command.args("-f rawvideo -pix_fmt nv12 -s 64x48 -r 60 -i pipe:0 -f lavfi -i".split(' '));
    command.arg("sine=440:sample_rate=48000:duration=10,volume=0:enable='lt(t,5)'");
    command.args(["-pix_fmt", "yuv420p", "-g", &key_every.to_string()]);
    command.args(["-sc_threshold", "1000000000"]);
    command.args(args.split(' ')).arg(file);
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    while let Some(picture) = pictures.next().unwrap() {
        pipe.write_all(picture.data()).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success(), "{}", file.display());
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn files_of_others_play_from_their_start() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    for (name, args, key_every) in OTHERS {
        let file = dir.path().join(name);
        of_others(&media, &file, args, *key_every);
        let probe = media.probe(&file, &Halt::default()).unwrap();
        let take = Take::of_file(&file, &probe).unwrap();
        let length = take.length.as_secs_f64();
        assert!((9.9..10.3).contains(&length), "{name} lasts {length}");
        let picture = &take.tiles[0].parts[0];
        assert_eq!(take.picture_rate(), Some(FrameRate::FPS_60), "{name}");
        let look = |number: usize, most| {
            let ask = PictureAsk {
                origin: picture.origin,
                ..ask(&file, FrameRate::FPS_60.time_of(number as u64))
            };
            read(&media, &ask, most)
        };
        // Some formats hold the first one for longer, until the sound begins, and all others stay that late.
        let all = look(0, 590);
        for (n, found) in all.iter().enumerate() {
            let is_near = found.is_some_and(|found| usize::from(found).abs_diff(n) <= 6);
            assert!(is_near, "{name}: {found:?} at {n}");
        }
        for number in (1..587).step_by(37) {
            assert_eq!(look(number, 3), all[number..number + 3], "{name}: {number}");
        }
        let sound = &take.sounds[0].parts[0];
        let loudest = |at: Duration| {
            let ask = SoundAsk {
                at,
                sounds: vec![SoundInput {
                    file: file.clone(),
                    stream: 0,
                    file_start: sound.file_start,
                    origin: sound.origin,
                }],
            };
            let mut out = vec![0.0; 960 * 10];
            media.sounds(&ask).unwrap().read(&mut out).unwrap();
            out.iter().fold(0.0, |most: f32, now| most.max(now.abs()))
        };
        for (at, is_heard) in [(0, false), (4800, false), (5100, true), (9000, true)] {
            let level = loudest(Duration::from_millis(at));
            assert_eq!(level > 0.05, is_heard, "{name} at {at} ms: {level}");
        }
        // Small ones for dragging: near their times, and never after them.
        let keys = |every| {
            let stream = media.key_pictures(&KeyAsk {
                file: file.clone(),
                file_start: Duration::ZERO,
                origin: picture.origin,
                every,
                size: SIZE,
            });
            let mut stream = stream.unwrap();
            let mut found = Vec::new();
            while let Some(picture) = stream.next().unwrap() {
                found.push(picture_number(&picture).unwrap());
            }
            found
        };
        let close = keys(2 * SECOND);
        let far = keys(5 * SECOND);
        if *key_every <= 60 {
            for (n, number) in close.iter().enumerate() {
                assert!(number.abs_diff(n as u16 * 120) <= 120, "{name}: {close:?}");
            }
            assert!(
                far.len() >= 2 && far[1].abs_diff(300) <= 180,
                "{name}: {far:?}"
            );
        }
    }
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn odd_files_say_what_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let media = media();
    let make = |name: &str, args: &str| {
        let file = dir.path().join(name);
        let mut command = media.ffmpeg.command();
        command.current_dir(dir.path());
        let output = command.args(args.split(' ')).arg(&file).output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{name}: {said}");
        file
    };
    let probe = |file: &Path| media.probe(file, &Halt::default());
    let size = |file: &Path| {
        let picture = probe(file).unwrap().picture.unwrap();
        (picture.width, picture.height)
    };
    let video = "-f lavfi -i testsrc=size=160x120:rate=24000/1001:duration=2 -pix_fmt yuv420p";
    let plain = make("plain.mp4", &format!("{video} -c:v libx264"));
    let film = probe(&plain).unwrap().picture.unwrap();
    assert_eq!(film.fps, FrameRate::new(24_000, 1001));
    let wide = make("wide.mp4", &format!("{video} -vf setsar=4/3 -c:v libx264"));
    assert_eq!(size(&wide), (213, 120));
    for (from, wanted) in [("plain.mp4", (120, 160)), ("wide.mp4", (120, 213))] {
        let args = format!("-display_rotation 90 -i {from} -c copy");
        assert_eq!(size(&make(&format!("turned-{from}"), &args)), wanted);
    }
    // What is asked for in that shape comes in it.
    let ask = PictureAsk {
        size: CanvasSize::new(120, 214),
        ..ask(dir.path().join("turned-wide.mp4"), SECOND)
    };
    assert_eq!(
        media
            .pictures(&ask)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .height(),
        214
    );

    let bright = "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc";
    let tags = "-color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc";
    let hdr = make("hdr.mkv", &format!("{video} -vf {bright} -c:v ffv1 {tags}"));
    assert!(probe(&hdr).unwrap().about.is_hdr);
    assert!(!probe(&plain).unwrap().about.is_hdr);

    let tone = "-f lavfi -i sine=duration=60";
    let video = video.replace(" -pix_fmt yuv420p", "");
    let two = "-metadata:s:a:0 language=eng -metadata:s:a:1 language=ger -disposition:a:1 default";
    let two = format!("{video} {tone} -map 0 -map 1 -map 1 -c:v libx264 -disposition:a:0 0 {two}");
    for name in ["two.mkv", "two.mp4"] {
        let sounds = probe(&make(name, &two)).unwrap().about.sounds;
        let sounds: Vec<_> = sounds
            .iter()
            .map(|sound| (sound.language.as_deref().unwrap(), sound.is_default))
            .collect();
        assert_eq!(sounds, [("eng", false), ("ger", true)], "{name}");
    }

    // A cover is no video, and the sound is not decoded to know what is in it.
    make(
        "cover.png",
        "-f lavfi -i color=red:size=300x300 -frames:v 1",
    );
    let cover = "-i cover.png -map 0 -map 1 -c:v copy -disposition:v attached_pic";
    let tags = "-metadata title=Waves -metadata artist=Somebody";
    let song = make("song.mp3", &format!("{tone} {cover} {tags}"));
    let found = probe(&song).unwrap();
    assert_eq!((found.picture, found.sounds), (None, 1));
    assert_eq!(found.about.title.as_deref(), Some("Waves"));
    assert_eq!(found.about.artist.as_deref(), Some("Somebody"));
    // Quiet at first and then not, and without a note on its length: by its first bytes it would be longer.
    let quiet = "volume=0:enable='lt(t,30)'";
    let args = format!("{tone} -af {quiet} -q:a 2 -write_xing 0 -id3v2_version 0");
    for (name, args) in [("vbr.mp3", &*args), ("a.aac", tone)] {
        let end = probe(&make(name, args)).unwrap().end.unwrap();
        assert!(
            end.abs_diff(60 * SECOND) < SECOND / 5,
            "{name} ends at {end:?}"
        );
    }

    // A list of addresses in the place of a film opens none of them.
    let list =
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nhttp://127.0.0.1:9/a.ts\n#EXT-X-ENDLIST\n";
    for name in ["list.ts", "list.m3u8"] {
        let file = dir.path().join(name);
        std::fs::write(&file, list).unwrap();
        assert!(probe(&file).is_err(), "{name}");
    }
    // Nor does one of files, which would show another film under its name.
    let file = dir.path().join("list.mpg");
    std::fs::write(&file, "ffconcat version 1.0\nfile plain.mp4\n").unwrap();
    assert!(probe(&file).is_err());
    // A film with the name of many pictures is itself.
    make("a1.jpg", "-f lavfi -i color=red:size=32x32 -frames:v 1");
    let file = dir.path().join("a%d.jpg");
    std::fs::copy(&plain, &file).unwrap();
    assert_eq!(size(&file), (160, 120));
}

#[test]
fn only_what_is_read_can_be_damaged() {
    // As ffmpeg 9.1 and 5.1 say it.
    for line in [
        "[in#0/matroska,webm @ 0x560565621e00] File ended prematurely",
        "[matroska,webm @ 0x560565621e00] File ended prematurely",
        "[in#0/flac @ 0x558aaedc4ac0] Error during demuxing: Input/output error",
        "[vist#0:0/h264 @ 0x561f611b6c00] [dec:h264 @ 0x561f61300980] corrupt decoded frame",
        "[h264 @ 0x56189e4cd240] error while decoding MB 34 15, bytestream 1871",
        "file:/x.mkv: Input/output error",
        "something new",
    ] {
        assert!(is_about_reading(line), "{line}");
    }
    for line in [
        "",
        "    Last message repeated 1 times",
        "x265 [info]: HEVC encoder version 4.1",
        "Svt[info]: SVT [version]: SVT-AV1",
        "[hevc_vaapi @ 0x560565621e00] No quality level set",
        "[vost#0:0/libx264 @ 0x55] [enc:libx264 @ 0x56] something",
        "[out#0/matroska @ 0x55] something",
    ] {
        assert!(!is_about_reading(line), "{line}");
    }
    let line =
        "[vist#0:0/h264 @ 0x561f611b6c00] [dec:h264 @ 0x561f61300980] corrupt decoded frame\n";
    assert_eq!(without_place(line), "corrupt decoded frame");
}
