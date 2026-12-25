//! What both examples need.

use deck_capture::CaptureStream;
use deck_core::media::{PixelFormat, VideoFrame};
use std::error::Error;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::{Duration, Instant};

/// Writes a frame as an RGBA PNG file.
pub fn save_png(frame: &VideoFrame, path: &Path) -> Result<(), Box<dyn Error>> {
    let mut pixels = Vec::new();
    frame.convert_into(PixelFormat::Rgba8, &mut pixels)?;
    // PNG has straight alpha.
    for [r, g, b, a] in pixels.as_chunks_mut::<4>().0 {
        if *a != 0 {
            for value in [r, g, b] {
                *value = (u16::from(*value) * 255 / u16::from(*a)).min(255) as u8;
            }
        }
    }
    let file = BufWriter::new(File::create(path)?);
    let mut encoder = png::Encoder::new(file, frame.width(), frame.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

/// Receives for a while, and reports and saves the last frame.
pub fn watch(
    stream: &CaptureStream,
    first_frame: Duration,
    watch: Duration,
    output: &Path,
) -> Result<(), Box<dyn Error>> {
    let info = stream.info();
    println!("opened: {:?}, stage: {}", info.backend, info.stage);
    let mut frame = stream.next_frame(first_frame)?;
    println!("first frame: {frame:?}");
    let start = Instant::now();
    let mut count = 1;
    while let Some(rest) = watch.checked_sub(start.elapsed()) {
        match stream.frames().recv_timeout(rest) {
            Ok(next) => {
                (frame, count) = (next, count + 1);
            }
            Err(flume::RecvTimeoutError::Timeout) => break,
            Err(flume::RecvTimeoutError::Disconnected) => {
                println!("the source ended: {:?}", stream.error());
                break;
            }
        }
    }
    println!("{count} frames in {:.1} s", start.elapsed().as_secs_f32());
    println!("{:#?}", stream.info());
    save_png(&frame, output)?;
    println!("saved {}", output.display());
    Ok(())
}
