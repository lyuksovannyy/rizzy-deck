//! Measures what the effects on an edited recording cost: a video of 1920x1080 with 60 pictures per second and two
//! sounds, which it makes itself in a temporary folder. It shows nothing and plays nothing. Needs ffmpeg.
//!
//! ```sh
//! cargo run --release -p deck-recorder --example effects_cost
//! ```

use deck_core::media::VideoFrame;
use deck_recorder::takes::fake::{FakeSound, take};
use deck_recorder::takes::{
    DrawAsk, Edit, EditedVideo, FfmpegMedia, FfmpegWriter, FileSettings, Foreign, Halt, KeptSound,
    Look, Media as _, PictureAsk, PictureInfo, PlayView, Player, SOUND_RATE, Seek, SoundAsk,
    SoundChain, SoundEdit, SoundInput, Take, VideoDrawer, WriteAsk, write_file,
};
use deck_recorder::{
    CanvasSize, EncoderCatalog, EncoderPreference, Ffmpeg, FrameRate, RecorderSettings,
};
use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const LENGTH: Duration = Duration::from_secs(12);
const SIZE: CanvasSize = CanvasSize::new(1920, 1080);
/// What a player shows it in on a screen of that size, and in a smaller window.
const ROOMS: [CanvasSize; 2] = [SIZE, CanvasSize::new(960, 540)];

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ffmpeg = Ffmpeg::locate(None)?;
    let media = FfmpegMedia::new(ffmpeg.clone());
    let writer = FfmpegWriter::new(EncoderCatalog::new(ffmpeg));
    let take = made(&media, dir.path())?;
    let edits = edits(&take);

    println!("Drawing one picture, on average:");
    let pictures = decoded(&media, &take)?;
    for room in ROOMS {
        for (name, edit) in &edits {
            let each = drawing(edit, &pictures, room);
            let ms = each.as_secs_f64() * 1000.0;
            println!("  {}x{}, {name}: {ms:.2} ms", room.width, room.height);
        }
    }

    println!("The effects on one sound:");
    sound_effects(&media, &take)?;

    println!("Playing six seconds of it, with both sounds:");
    for room in ROOMS {
        for (name, edit) in &edits {
            let found = playing(&media, &take, edit, room)?;
            println!("  {}x{}, {name}: {found}", room.width, room.height);
        }
    }

    println!("Saving {} s of it:", LENGTH.as_secs() - 1);
    for encoder in [EncoderPreference::Auto, EncoderPreference::Software] {
        for (name, edit) in &edits {
            let time = saving(&media, &writer, &take, edit, encoder, dir.path())?;
            println!("  {encoder:?}, {name}: {time}");
        }
    }
    Ok(())
}

/// The files, encoded as a recording is.
fn made(media: &FfmpegMedia, folder: &Path) -> Result<Take> {
    let mut take = take(&[(SIZE.width, SIZE.height)], 2);
    take.length = LENGTH;
    let seconds = LENGTH.as_secs().to_string();
    let run = |args: &str, to: &Path| -> Result<()> {
        let mut command = std::process::Command::new(media.ffmpeg().path());
        command.args(["-loglevel", "error"]);
        command.args(args.split(' ')).args(["-t", &seconds]).arg(to);
        match command.status()?.success() {
            true => Ok(()),
            false => Err("ffmpeg could not make a file".into()),
        }
    };
    let video = folder.join("video.mkv");
    // The grain of a real picture, which no test picture has.
    run(
        "-f lavfi -i testsrc2=s=1920x1080:r=60,noise=alls=6:allf=t -c:v libx264 -preset veryfast \
         -crf 20 -pix_fmt yuv420p -g 120",
        &video,
    )?;
    take.tiles[0].parts[0].file = video;
    for (sound, wave) in take.sounds.iter_mut().zip([
        "sin(2*PI*220*t)*pow(sin(PI*3*t),2)*0.3+0.05*(random(0)-0.5)",
        "sin(2*PI*330*t)*pow(sin(PI*2*t),2)*0.2+0.02*(random(1)-0.5)",
    ]) {
        let file = folder.join(format!("{}.flac", sound.id));
        run(
            &format!("-f lavfi -i aevalsrc=exprs='{wave}':s=48000,aformat=channel_layouts=stereo"),
            &file,
        )?;
        sound.parts[0].file = file;
    }
    Ok(take)
}

/// Nothing but a trim, which has everything decoded and encoded as well, and all effects at once.
fn edits(take: &Take) -> Vec<(&'static str, Edit)> {
    let trim = Edit {
        start_ms: 1000,
        ..Edit::default()
    };
    let with_look = |look: Look| {
        let mut edit = trim.clone();
        edit.change_track(&take.tiles[0].id, |track| track.look = look);
        edit
    };
    let colors = Look {
        brightness: 0.1,
        contrast: 0.2,
        saturation: -0.3,
        blur: 0.0,
    };
    let blur = Look {
        blur: 0.3,
        ..Look::default()
    };
    let mut all = with_look(Look {
        blur: 0.3,
        ..colors
    });
    all.change_track(&take.tiles[0].id, |track| {
        (track.crop.left, track.crop.bottom) = (0.1, 0.1);
    });
    for sound in &take.sounds {
        all.change_track(&sound.id, |track| track.sound = SOUND);
    }
    (all.fade_in_ms, all.fade_out_ms) = (1000, 1000);
    vec![
        ("no effects", trim.clone()),
        ("colors", with_look(colors)),
        ("blur", with_look(blur)),
        ("all effects", all),
    ]
}

const SOUND: SoundEdit = SoundEdit {
    volume_db: 3.0,
    reduce_noise: true,
    even_volume: true,
};

fn info() -> PictureInfo {
    PictureInfo {
        width: SIZE.width,
        height: SIZE.height,
        fps: Some(FrameRate::FPS_60),
    }
}

fn decoded(media: &FfmpegMedia, take: &Take) -> Result<Vec<VideoFrame>> {
    let mut stream = media.pictures(&PictureAsk {
        file: take.tiles[0].parts[0].file.clone(),
        file_start: Duration::ZERO,
        origin: Duration::ZERO,
        at: Duration::from_secs(3),
        rate: FrameRate::FPS_60,
        size: SIZE,
        use_hardware: false,
    })?;
    let mut pictures = Vec::new();
    while pictures.len() < 60
        && let Some(picture) = stream.next()?
    {
        let at = Duration::from_secs(3) + FrameRate::FPS_60.time_of(pictures.len() as u64);
        pictures.push(picture.with_pts(at));
    }
    Ok(pictures)
}

/// As the player draws it, from pictures in the size of the video.
fn drawing(edit: &Edit, pictures: &[VideoFrame], size: CanvasSize) -> Duration {
    let mut drawer = VideoDrawer::new();
    let mut draw = |picture: &VideoFrame| {
        let ask = DrawAsk {
            edit,
            video: EditedVideo {
                id: "Screen",
                picture: info(),
            },
            size,
            length: LENGTH,
            at: picture.pts(),
        };
        drawer.draw(&ask, picture)
    };
    draw(&pictures[0]);
    let start = Instant::now();
    for picture in &pictures[1..] {
        draw(picture);
    }
    start.elapsed() / (pictures.len() as u32 - 1)
}

fn sound_effects(media: &FfmpegMedia, take: &Take) -> Result<()> {
    let mut stream = media.sounds(&SoundAsk {
        at: Duration::ZERO,
        sounds: vec![SoundInput {
            file: take.sounds[0].parts[0].file.clone(),
            stream: 0,
            file_start: Duration::ZERO,
            origin: Duration::ZERO,
        }],
    })?;
    let mut stereo = vec![0.0; 2 * 10 * SOUND_RATE as usize];
    stream.read(&mut stereo)?;
    let start = Instant::now();
    let mut chain = SoundChain::new(SOUND);
    let made = start.elapsed();
    for block in stereo.chunks_mut(2 * SOUND_RATE as usize / 100) {
        chain.process(block);
    }
    let each = (start.elapsed() - made).as_secs_f64() * 100.0;
    println!(
        "  {each:.1} ms for a second of sound, {:.1} ms to begin, and {:.0} ms to hear the two seconds before a seek",
        made.as_secs_f64() * 1000.0,
        2.0 * each
    );
    Ok(())
}

/// How it plays in real time, without a device.
fn playing(media: &FfmpegMedia, take: &Take, edit: &Edit, room: CanvasSize) -> Result<String> {
    let sound = FakeSound::default();
    let shown = Arc::new(AtomicU64::new(0));
    let counted = shown.clone();
    let on_pictures = move |_| {
        counted.fetch_add(1, Ordering::Relaxed);
    };
    let (media, take) = (Arc::new(media.clone()), Arc::new(take.clone()));
    let player = Player::open(media, take, sound.maker(), Box::new(on_pictures))?;
    player.set_view(PlayView {
        tiles: BTreeMap::from([(0, room)]),
        ..PlayView::default()
    });
    player.set_edit(Arc::new(edit.clone()));
    player.seek(Duration::from_secs(3), Seek::Exact);
    player.play();
    let asked = Instant::now();
    let limit = Duration::from_secs(60);
    let pass = |from: &mut Instant| {
        std::thread::sleep(Duration::from_millis(5));
        let now = Instant::now();
        let heard = sound.advance(now - *from);
        *from = now;
        heard
    };
    let mut last = asked;
    while pass(&mut last).is_zero() {
        if asked.elapsed() > limit {
            return Err("nothing is played".into());
        }
    }
    let begun = asked.elapsed();
    let (start, before) = (Instant::now(), shown.load(Ordering::Relaxed));
    let mut heard = Duration::ZERO;
    while start.elapsed() < Duration::from_secs(6) {
        heard += pass(&mut last);
    }
    let pictures = shown.load(Ordering::Relaxed) - before;
    let state = player.state();
    player.close();
    Ok(format!(
        "{:.1} pictures per second{}, {:.2} of 6 s heard, begun after {:.2} s",
        pictures as f64 / 6.0,
        state
            .reduced_fps
            .map_or(String::new(), |fps| format!(" (reduced to {fps})")),
        heard.as_secs_f64(),
        begun.as_secs_f64(),
    ))
}

fn saving(
    media: &FfmpegMedia,
    writer: &FfmpegWriter,
    take: &Take,
    edit: &Edit,
    encoder: EncoderPreference,
    folder: &Path,
) -> Result<String> {
    let edit = Arc::new(edit.clone());
    let mut settings = FileSettings::from(&RecorderSettings::default());
    settings.video.encoder = encoder;
    let video = WriteAsk {
        file: take.tiles[0].parts[0].file.clone(),
        file_start: Duration::ZERO,
        file_end: Some(LENGTH),
        picture: Some(info()),
        sounds: Vec::new(),
        has_all_sounds: true,
        edit,
        video: take.tiles[0].id.clone(),
        length: LENGTH,
        chapters: None,
        settings,
        foreign: Foreign::default(),
    };
    let write = |ask: &WriteAsk, to: &Path| -> Result<Duration> {
        let start = Instant::now();
        write_file(media, writer, ask, to, &Halt::default(), &mut |_| {})?;
        Ok(start.elapsed())
    };
    // Finding the encoders is no part of it.
    write(&video, &folder.join("first.mkv"))?;
    let pictures = write(&video, &folder.join("new.mkv"))?;
    let mut sounds = Duration::ZERO;
    for sound in &take.sounds {
        let ask = WriteAsk {
            file: sound.parts[0].file.clone(),
            picture: None,
            sounds: vec![KeptSound {
                stream: 0,
                id: sound.id.clone(),
            }],
            video: String::new(),
            ..video.clone()
        };
        sounds += write(&ask, &folder.join("new.flac"))?;
    }
    Ok(format!(
        "{:.1} s for the video, {:.2} s for both sounds",
        pictures.as_secs_f64(),
        sounds.as_secs_f64()
    ))
}
