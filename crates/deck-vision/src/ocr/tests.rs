//! Tests with a program that answers like Tesseract, and with the real one where it is installed.

use super::*;
use ab_glyph::{Font as _, FontRef, Glyph, PxScale, ScaleFont as _, point};
use deck_core::media::{PixelFormat, VideoFrame};
use image::{GrayImage, Luma};
use std::time::Duration;

/// Tuffy, which is in the public domain and has Latin, Greek and Cyrillic letters.
static FONT: &[u8] = include_bytes!("../../tests/fixtures/Tuffy.ttf");

/// Lines of text, black on white.
pub(crate) fn letters(width: u32, height: u32, size: f32, lines: &[&str]) -> GrayImage {
    let mut image = GrayImage::from_pixel(width, height, Luma([255]));
    let font = FontRef::try_from_slice(FONT).unwrap();
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    for (row, line) in lines.iter().enumerate() {
        let mut at = point(size, size * 1.6 * (row + 1) as f32);
        for c in line.chars() {
            let id = font.glyph_id(c);
            assert!(id.0 != 0, "the font has no {c}");
            let glyph: Glyph = id.with_scale_and_position(scale, at);
            at.x += scaled.h_advance(id);
            let Some(outline) = font.outline_glyph(glyph) else {
                continue;
            };
            let corner = outline.px_bounds().min;
            outline.draw(|x, y, coverage| {
                let (x, y) = (corner.x as u32 + x, corner.y as u32 + y);
                if x < width && y < height {
                    let pixel = image.get_pixel_mut(x, y);
                    pixel.0[0] = pixel.0[0].min((255.0 * (1.0 - coverage)) as u8);
                }
            });
        }
    }
    image
}

fn picture(grey: &GrayImage, dark: [u8; 3], light: [u8; 3]) -> Picture {
    let pixels: Vec<u8> = (grey.as_raw().iter())
        .flat_map(|&v| {
            let part = |i: usize| {
                let (dark, light) = (f32::from(dark[i]), f32::from(light[i]));
                (dark + (light - dark) * f32::from(v) / 255.0) as u8
            };
            [part(2), part(1), part(0), 255]
        })
        .collect();
    let (width, height) = grey.dimensions();
    let format = PixelFormat::Bgra8;
    let frame = VideoFrame::packed(width, height, format, pixels, Duration::ZERO).unwrap();
    Picture::from_frame(&frame).unwrap()
}

/// The number of letters to change to get from one text to the other, for each letter.
fn error_rate(is: &str, should: &str) -> f32 {
    let (is, should): (Vec<char>, Vec<char>) = (is.chars().collect(), should.chars().collect());
    let mut row: Vec<usize> = (0..=should.len()).collect();
    for (i, a) in is.iter().enumerate() {
        let mut before = std::mem::replace(&mut row[0], i + 1);
        for (j, b) in should.iter().enumerate() {
            let change = before + usize::from(a != b);
            before = row[j + 1];
            row[j + 1] = change.min(before + 1).min(row[j] + 1);
        }
    }
    row[should.len()] as f32 / should.len() as f32
}

/// The colors of a light page, a dark editor and faint grey text.
const COLORS: [([u8; 3], [u8; 3]); 3] = [
    ([0, 0, 0], [255, 255, 255]),
    ([212, 212, 220], [30, 30, 36]),
    ([130, 130, 130], [245, 245, 245]),
];

fn check_reading(tag: &str, lines: &[&str]) {
    let should = lines.join("\n");
    for (letters_color, ground) in COLORS {
        // The size of text on a screen.
        let grey = letters(640, 120, 17.0, lines);
        let picture = picture(&grey, letters_color, ground);
        let languages = Languages::Chosen(vec![Tag::new(tag)]);
        let result = Tesseract::new().read(&picture, &languages, &Cancel::new());
        let result = result.unwrap();
        // Paragraphs are a matter of taste.
        let text = result.text(true).replace("\n\n", "\n");
        let rate = error_rate(&text, &should);
        assert!(rate < 0.03, "{tag} on {ground:?}: {rate}\n{text}");
        let word = &result.lines[0].words[0];
        let (x, y) = (word.area.x, word.area.y);
        assert!((12..24).contains(&x) && (8..24).contains(&y), "{word:?}");
    }
}

/// Skipped where Tesseract or the language is not installed.
#[test]
fn text_is_read_with_the_tesseract_that_is_installed() {
    let ready = match Tesseract::new().status() {
        Ok(status) => {
            assert!(status.version.is_some());
            status.ready
        }
        Err(OcrError::EngineMissing { .. }) => return eprintln!("skipped: no Tesseract"),
        Err(error) => panic!("{error}"),
    };
    let texts = [
        (
            "en",
            [
                "Open the settings and choose",
                "a new shortcut for 25 windows.",
            ],
        ),
        (
            "af",
            ["Die vinnige hond spring oor", "die hek in die groot tuin."],
        ),
    ];
    let mut readable = texts
        .iter()
        .filter(|(tag, _)| ready.contains(&Tag::new(tag)));
    match readable.next() {
        Some((tag, lines)) => check_reading(tag, lines),
        None => eprintln!("skipped: neither English nor Afrikaans is installed"),
    }
}

#[test]
#[ignore = "needs Tesseract with English, Ukrainian and German"]
fn three_languages_are_read_with_few_mistakes() {
    check_reading(
        "en",
        &[
            "Open the settings and choose",
            "a new shortcut for 25 windows.",
        ],
    );
    check_reading(
        "de",
        &[
            "Die Übersicht zeigt größere Fenster",
            "für jeden Bildschirm öfter an.",
        ],
    );
    check_reading(
        "uk",
        &[
            "Відкрийте налаштування і виберіть",
            "нове сполучення клавіш для їжака.",
        ],
    );
}

#[cfg(unix)]
mod stand_in {
    use super::*;
    use std::time::Instant;

    /// `tests/fixtures/tesseract.sh`, which does what the name of its first language says.
    const PROGRAM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tesseract.sh");

    fn stand_in() -> Tesseract {
        Tesseract::at(PROGRAM.into())
    }

    fn read(tags: &[&str], cancel: &Cancel) -> Result<TextResult, OcrError> {
        // Large enough to fill a pipe.
        let mut state = 1_u32;
        let noise = GrayImage::from_fn(300, 300, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Luma([(state >> 24) as u8])
        });
        let picture = picture(&noise, [0; 3], [255; 3]);
        let languages = Languages::Chosen(tags.iter().map(|tag| Tag::new(tag)).collect());
        stand_in().read(&picture, &languages, cancel)
    }

    #[test]
    fn a_program_that_answers_is_understood() {
        let status = stand_in().status().unwrap();
        assert_eq!(status.version.as_deref(), Some("5.0.0-stand-in"));
        assert_eq!(status.state(&Tag::new("en")), LanguageState::Ready);
        assert_eq!(status.state(&Tag::new("uk")), LanguageState::Missing);
        assert_eq!(status.state(&Tag::new("tlh")), LanguageState::Unsupported);
        assert!(status.is_ready_for(&[Tag::new("uk"), Tag::new("en")]));
        assert!(!status.is_ready_for(&[Tag::new("uk")]) && !status.is_ready_for(&[]));

        let result = read(&["en", "uk"], &Cancel::new()).unwrap();
        // It says what it got, so that this also shows that the whole picture arrived.
        assert_eq!(result.text(true), "eng PNG whole 4");
        assert_eq!(result.used, [Tag::new("en")]);
        assert_eq!(result.left_out, [(Tag::new("uk"), LanguageState::Missing)]);
        assert!(!format!("{result:?}").contains("whole"));
    }

    #[test]
    fn a_failure_says_why() {
        let error = read(&["de"], &Cancel::new()).unwrap_err();
        let detail = "Error, something is broken".into();
        assert_eq!(error, OcrError::Failed { detail });
        // It writes more than fits into a pipe before it reads anything.
        assert!(read(&["fr"], &Cancel::new()).unwrap().is_empty());
        for languages in [Languages::Automatic, Languages::Chosen(Vec::new())] {
            let picture = picture(&GrayImage::new(9, 9), [0; 3], [9; 3]);
            let result = stand_in().read(&picture, &languages, &Cancel::new());
            assert_eq!(result.unwrap_err(), OcrError::NoLanguageChosen);
        }
        let nowhere = Tesseract::at("/nowhere/tesseract".into());
        assert!(matches!(nowhere.status(), Err(OcrError::Failed { .. })));
    }

    #[test]
    fn a_program_that_hangs_is_stopped() {
        let cancel = Cancel::new();
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                cancel.cancel();
            });
            // It has a helper that would hold the output open for a minute.
            assert_eq!(read(&["es"], &cancel).unwrap_err(), OcrError::Cancelled);
        });
        assert!(started.elapsed() < Duration::from_secs(20));

        let deadline = Instant::now() + Duration::from_millis(100);
        let args = ["-", "-", "-l", "spa"];
        let result = process::run(PROGRAM.as_ref(), args, Vec::new(), deadline, &Cancel::new());
        assert_eq!(result.err(), Some(OcrError::TimedOut));
    }
}

#[test]
fn errors_say_what_to_do() {
    let error = OcrError::EngineMissing {
        program: "Tesseract".into(),
        how_to_get: Advice {
            command: Some("get it".into()),
            note: "Then start again.".into(),
        },
    };
    let text =
        "Tesseract is needed to read text and is not installed: run `get it`. Then start again";
    assert_eq!(error.to_string(), text);
    assert_eq!(list(&["a", "b", "c"]), "a, b and c");
}
