//! Every supported format, encoded by ffmpeg. Needs ffmpeg with the usual encoders, so run it with
//! `cargo test -p deck-soundboard --test formats -- --ignored --nocapture`.

use deck_soundboard::{DecodeError, SoundReader, Waveform, probe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn ffmpeg(input: &[&str], options: &[&str], output: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(input)
        .args(options)
        .arg(output)
        .status()
        .expect("ffmpeg runs");
    assert!(status.success(), "ffmpeg made {}", output.display());
}

fn decode(path: &Path, start: f64, end: Option<f64>) -> Vec<f32> {
    let end = end.map(Duration::from_secs_f64);
    SoundReader::open_range(path, 48_000, Duration::from_secs_f64(start), end)
        .and_then(|mut reader| reader.read_to_end(u64::MAX))
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .unwrap()
}

/// The largest difference between two pieces of audio.
fn difference(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).fold(0.0, |d, (a, b)| d.max((a - b).abs()))
}

/// How many frames `a` lags behind `b`, within a tenth of a second.
fn lag(a: &[f32], b: &[f32]) -> isize {
    let (from, count) = (48_000, 2_000);
    (-4_800isize..=4_800)
        .min_by(|&x, &y| {
            let error = |lag: isize| -> f32 {
                (from..from + count)
                    .map(|i| a[(i + lag) as usize * 2] - b[i as usize * 2])
                    .map(|d| d * d)
                    .sum()
            };
            error(x).total_cmp(&error(y))
        })
        .unwrap()
}

#[test]
#[ignore = "needs ffmpeg"]
fn every_format_decodes_seeks_and_loops() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = |name: &str| -> PathBuf { dir.path().join(name) };
    let source = path("source.wav");
    // A rising tone, so that a wrong position is a wrong sample.
    let tone = "aevalsrc=0.5*sin(2*PI*(200*t+60*t*t)):s=44100:d=5,aformat=channel_layouts=stereo";
    let tags = ["-metadata", "title=Tone", "-metadata", "artist=Me"];
    ffmpeg(&["-f", "lavfi", "-i", tone], &tags, &source);
    let source_name = source.to_str().unwrap();
    let reference = decode(&source, 0.0, None);

    let formats: [(&str, &[&str], &str); 16] = [
        ("t.mp3", &["-c:a", "libmp3lame", "-b:a", "192k"], "mp3"),
        ("vbr.mp3", &["-c:a", "libmp3lame", "-q:a", "2"], "mp3"),
        (
            "noxing.mp3",
            &["-c:a", "libmp3lame", "-write_xing", "0"],
            "mp3",
        ),
        ("t.flac", &["-c:a", "flac"], "flac"),
        ("t.ogg", &["-c:a", "libvorbis", "-q:a", "7"], "vorbis"),
        ("t.opus", &["-c:a", "libopus", "-b:a", "160k"], "opus"),
        ("opus.ogg", &["-c:a", "libopus", "-b:a", "160k"], "opus"),
        ("t.webm", &["-c:a", "libopus", "-b:a", "160k"], "opus"),
        ("t.m4a", &["-c:a", "aac", "-b:a", "192k"], "aac"),
        ("t.aac", &["-c:a", "aac", "-b:a", "192k"], "aac"),
        ("alac.m4a", &["-c:a", "alac"], "alac"),
        ("t.aiff", &["-c:a", "pcm_s16be"], "pcm_s16be"),
        ("adpcm.wav", &["-c:a", "adpcm_ms"], "adpcm_ms"),
        ("mulaw.wav", &["-c:a", "pcm_mulaw"], "pcm_mulaw"),
        ("s24.wav", &["-c:a", "pcm_s24le"], "pcm_s24le"),
        ("surround.flac", &["-ac", "6", "-c:a", "flac"], "flac"),
    ];
    let mut failures = Vec::new();
    for (name, options, codec) in formats {
        let file = path(name);
        ffmpeg(&["-i", source_name], options, &file);
        let info = probe(&file).unwrap_or_else(|error| panic!("{name}: {error}"));
        let whole = decode(&file, 0.0, None);
        let seconds = whole.len() as f64 / 96_000.0;
        let part = decode(&file, 2.0, Some(3.0));
        let seek_error = difference(&part[2_000..90_000], &whole[2 * 96_000 + 2_000..]);
        let mut reader = SoundReader::open_range(
            &file,
            48_000,
            Duration::from_secs(2),
            Some(Duration::from_secs(3)),
        )
        .unwrap();
        reader.read_to_end(u64::MAX).unwrap();
        reader.rewind().unwrap();
        let again = reader.read_to_end(u64::MAX).unwrap().unwrap();
        let loop_error = difference(&again, &part);
        let shift = lag(&whole, &reference);
        println!(
            "{name:14} {:9} {:10} stated {:?}, decoded {seconds:.4} s, late by {shift} frames, \
             seek error {seek_error:.5}, loop error {loop_error:.5}, title {:?}",
            info.container, info.codec, info.duration, info.title
        );
        let peak = whole.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        let ok = info.codec == codec
            && (seconds - 5.0).abs() < 0.08
            && part.len().abs_diff(96_000) <= 4
            && seek_error < 0.02
            && loop_error < 0.001
            // An MP3 without its header, and AAC, do not say how much padding they start with.
            && (shift == 0 || (codec == "aac" || name == "noxing.mp3") && shift < 2_400)
            && (0.1..0.75).contains(&peak);
        if !ok {
            failures.push(name);
        }
        assert_eq!(
            Waveform::compute(&file).unwrap().duration().as_secs(),
            seconds as u64
        );
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "needs ffmpeg"]
fn unsupported_formats_say_so() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    for (name, codec) in [("t.wma", "wmav2"), ("t.ac3", "ac3")] {
        let file = dir.path().join(name);
        let input = ["-f", "lavfi", "-i", "sine=d=1"];
        ffmpeg(&input, &["-c:a", codec], &file);
        let error = probe(&file).unwrap_err();
        println!("{error}");
        assert!(matches!(error, DecodeError::Unsupported { .. }), "{name}");
    }
}
