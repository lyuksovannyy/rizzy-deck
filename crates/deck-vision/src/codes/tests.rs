use super::*;
use crate::payload::Payload;
use deck_core::media::{PixelFormat, VideoFrame};

/// A development build is slow, and other tests run at the same time.
const LONG: Duration = Duration::from_secs(120);

fn picture(grey: &GrayImage) -> Picture {
    let pixels: Vec<u8> = (grey.as_raw().iter())
        .flat_map(|&v| [v, v, v, 255])
        .collect();
    let (width, height) = grey.dimensions();
    let format = PixelFormat::Bgra8;
    let frame = VideoFrame::packed(width, height, format, pixels, Duration::ZERO).unwrap();
    Picture::from_frame(&frame).unwrap()
}

/// Reads on this thread, so that tests at the same time do not take the places of each other.
fn read_all(grey: &GrayImage) -> Vec<Code> {
    read_with(grey, Effort::Whole)
}

fn read_with(grey: &GrayImage, effort: Effort) -> Vec<Code> {
    let mut codes = Vec::new();
    read(&picture(grey).grey(), effort, &Cancel::new(), |found| {
        codes.extend(found);
    });
    tidy(codes)
}

fn texts(grey: &GrayImage) -> Vec<String> {
    read_all(grey).into_iter().map(|code| code.text).collect()
}

/// A code with `module` pixels to each of its squares and a border of four.
fn qr(text: &str, module: u32) -> GrayImage {
    let level = qrcode::EcLevel::H;
    let code = qrcode::QrCode::with_error_correction_level(text, level).unwrap();
    let side = code.width() as u32;
    let colors = code.to_colors();
    let image = GrayImage::from_fn(side * module, side * module, |x, y| {
        let at = (y / module * side + x / module) as usize;
        Luma([colors[at].select(0, 255)])
    });
    with_border(&image, 4 * module, 255)
}

fn fixture(name: &str) -> GrayImage {
    let file = format!("{}/tests/fixtures/{name}.png", env!("CARGO_MANIFEST_DIR"));
    Picture::open(file.as_ref()).unwrap().grey()
}

fn scaled(image: &GrayImage, scale: f32) -> GrayImage {
    let size = |side: u32| (side as f32 * scale) as u32;
    let (width, height) = (size(image.width()), size(image.height()));
    imageops::resize(image, width, height, FilterType::Nearest)
}

/// Letters of a real font, black on white.
fn letters(width: u32, height: u32, size: f32, lines: &[&str]) -> GrayImage {
    crate::ocr::tests::letters(width, height, size, lines)
}

#[test]
fn a_qr_code_is_read_in_any_state() {
    let text = "https://example.org/a?b=1";
    let plain = qr(text, 5);
    let mut inverted = plain.clone();
    imageops::invert(&mut inverted);
    let mut faint = plain.clone();
    faint.pixels_mut().for_each(|p| p.0[0] = 90 + p.0[0] / 4);
    // The logo that many have in the middle.
    let mut logo = plain.clone();
    let (middle, half) = (logo.width() / 2, logo.width() / 14);
    for y in middle - half..middle + half {
        for x in middle - half..middle + half {
            logo.put_pixel(x, y, Luma([200]));
        }
    }
    let cut =
        imageops::crop_imm(&plain, 20, 20, plain.width() - 40, plain.height() - 40).to_image();
    let mut screen = GrayImage::from_pixel(1900, 1000, Luma([30]));
    imageops::replace(&mut screen, &plain, 1400, 300);
    let mut large = GrayImage::from_pixel(3840, 2160, Luma([240]));
    imageops::replace(&mut large, &plain, 3000, 1500);
    for (what, image) in [
        ("small", qr(text, 2)),
        ("huge", qr(text, 40)),
        ("inverted", inverted),
        ("faint", faint),
        ("blurred", imageops::blur(&plain, 2.0)),
        ("turned", imageops::rotate90(&plain)),
        ("logo", logo),
        ("without a border", cut),
        ("uneven", scaled(&plain, 1.37)),
        ("on a dark screen", screen),
        ("on a large screen", large),
        ("plain", plain),
    ] {
        assert_eq!(texts(&image), [text], "{what}");
    }
}

#[test]
fn a_code_says_what_it_is_and_where() {
    let mut image = GrayImage::from_pixel(1500, 700, Luma([255]));
    imageops::replace(&mut image, &qr("WIFI:S:a;P:b;;", 6), 900, 100);
    let codes = read_all(&image);
    let [code] = &codes[..] else {
        panic!("{codes:?}")
    };
    assert_eq!(code.format, Format::QrCode);
    assert_eq!(code.bytes, b"WIFI:S:a;P:b;;");
    assert!(matches!(code.payload, Payload::Wifi(_)));
    let ((left, top), (right, bottom)) = bounds(&code.corners).unwrap();
    // The border is 24 pixels, and version 3 has 29 squares.
    for (is, should) in [
        (left, 924.0),
        (top, 124.0),
        (right, 924.0 + right - left),
        (bottom - top, right - left),
    ] {
        assert!((is - should).abs() < 8.0, "{:?}", code.corners);
    }
    assert_eq!(format!("{code:?}"), "Code(QR code, Wifi(..))");
}

#[test]
fn text_in_any_language_survives() {
    let long = "0123456789 ABC/def ".repeat(30);
    for text in [
        "\u{41f}\u{440}\u{438}\u{432}\u{456}\u{442}, \u{441}\u{432}\u{456}\u{442}\u{435}!",
        "\u{65e5}\u{672c}\u{8a9e}",
        "caf\u{e9}",
        "\u{1f600}",
        "two\nlines",
        &long,
    ] {
        assert_eq!(texts(&qr(text, 3)), [text]);
    }
}

#[test]
fn several_codes_are_listed_from_top_to_bottom() {
    let mut image = GrayImage::from_pixel(1200, 900, Luma([255]));
    imageops::replace(&mut image, &qr("three", 4), 100, 600);
    imageops::replace(&mut image, &qr("one", 4), 700, 20);
    imageops::replace(&mut image, &qr("two", 4), 50, 250);
    imageops::replace(&mut image, &scaled(&fixture("ean13"), 2.0), 700, 400);
    assert_eq!(texts(&image), ["one", "two", "4006381333931", "three"]);
}

#[test]
fn the_other_kinds_are_read() {
    // See the README next to them.
    for (name, format, text) in [
        ("microqr", Format::MicroQrCode, "12345"),
        ("datamatrix", Format::DataMatrix, "Rizzy Deck 42"),
        ("aztec", Format::Aztec, "Rizzy Deck 42"),
        ("pdf417", Format::Pdf417, "Rizzy Deck 42"),
        ("ean13", Format::Ean13, "4006381333931"),
        ("ean8", Format::Ean8, "96385074"),
        ("upca", Format::UpcA, "036000291452"),
        ("upce", Format::UpcE, "01234565"),
        ("code39", Format::Code39, "RIZZY39"),
        ("code93", Format::Code93, "RIZZY93"),
        ("code128", Format::Code128, "RIZZY-128"),
    ] {
        let image = fixture(name);
        for image in [
            scaled(&image, 3.0),
            imageops::rotate90(&scaled(&image, 2.0)),
        ] {
            let codes = read_all(&image);
            let [code] = &codes[..] else {
                panic!("{name}: {codes:?}")
            };
            assert_eq!((code.format, code.text.as_str()), (format, text), "{name}");
            assert_eq!(code.corners.len() == 2, format.is_barcode(), "{name}");
        }
    }
}

#[test]
fn nothing_is_found_where_there_is_nothing() {
    let stripes = GrayImage::from_fn(600, 200, |x, _| {
        Luma([if x / 3 % 2 == 0 { 0 } else { 255 }])
    });
    let uneven = GrayImage::from_fn(800, 200, |x, _| Luma([(x * x / 7 % 2 * 255) as u8]));
    let checks = GrayImage::from_fn(400, 400, |x, y| Luma([((x / 5 + y / 5) % 2 * 255) as u8]));
    let mut state = 1_u32;
    let noise = GrayImage::from_fn(400, 400, |_, _| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        Luma([(state >> 24) as u8])
    });
    let text = letters(
        900,
        300,
        22.0,
        &[
            "The quick brown fox |||| || | jumps || over",
            "HILLIIH ||| ILLI 1234 #### ||||",
        ],
    );
    for (what, image) in [
        ("stripes", stripes),
        ("uneven", uneven),
        ("checks", checks),
        ("noise", noise),
        ("text", text),
        ("one pixel", GrayImage::new(1, 1)),
        ("a line", GrayImage::new(3000, 1)),
        ("empty", GrayImage::from_pixel(700, 300, Luma([255]))),
    ] {
        assert_eq!(read_all(&image), [], "{what}");
    }
}

#[test]
fn a_barcode_on_one_line_only_is_not_believed() {
    let code = scaled(&fixture("ean13"), 3.0);
    let mut line = GrayImage::from_pixel(code.width(), 200, Luma([255]));
    for y in 98..103 {
        for x in 0..code.width() {
            line.put_pixel(x, y, *code.get_pixel(x, code.height() / 2));
        }
    }
    assert_eq!(read_all(&line), []);
}

#[test]
fn a_glance_finds_what_is_held_into_the_camera() {
    let glance = |grey: &GrayImage| {
        let found = read_with(grey, Effort::Glance).into_iter();
        found
            .map(|code| (code.text, code.corners[0]))
            .collect::<Vec<_>>()
    };
    // Dark, uneven, and as large as cameras have it.
    let code = scaled(&qr("https://example.org", 10), 1.0);
    let mut scene = GrayImage::from_fn(1920, 1080, |x, y| Luma([60 + (x / 40 + y / 40) as u8]));
    image::imageops::replace(&mut scene, &code, 900, 300);
    let found = glance(&scene);
    assert_eq!(found[0].0, "https://example.org");
    let (x, y) = found[0].1;
    assert!((900.0..1000.0 + code.width() as f32).contains(&x), "{x}");
    assert!((300.0..400.0 + code.height() as f32).contains(&y), "{y}");
    let mut dark = scene.clone();
    image::imageops::invert(&mut dark);
    assert_eq!(glance(&dark).len(), 1);
    assert!(glance(&scaled(&fixture("ean13"), 3.0)).len() == 1);
}

#[test]
fn the_call_ends_when_it_is_told_to() {
    let image = picture(&qr("x", 4));
    let cancel = Cancel::new();
    let codes = decode_within(&image, &cancel, LONG, Effort::Whole).unwrap();
    assert_eq!(codes[0].text, "x");
    cancel.cancel();
    assert_eq!(decode(&image, &cancel), Err(CodeError::Cancelled));

    let (sender, steps) = flume::unbounded();
    let soon = || Instant::now() + Duration::from_millis(20);
    assert_eq!(collect(&steps, &cancel, soon()), Err(CodeError::Cancelled));
    let cancel = Cancel::new();
    assert_eq!(collect(&steps, &cancel, soon()), Err(CodeError::TimedOut));
    // What was found by then is not thrown away.
    sender.send(codes.clone()).unwrap();
    assert_eq!(collect(&steps, &cancel, soon()), Ok(codes));
}

#[test]
fn only_so_many_pictures_are_read_at_a_time() {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let first = Permit::take(&COUNT, 2);
    let second = Permit::take(&COUNT, 2);
    assert!(first.is_some() && second.is_some() && Permit::take(&COUNT, 2).is_none());
    drop(first);
    assert!(Permit::take(&COUNT, 2).is_some());
}
