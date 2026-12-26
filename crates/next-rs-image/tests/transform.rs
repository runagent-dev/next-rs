//! CAC-7, SEC-7: the images themselves. `compat/server/images.test.mjs` compares the pictures with those of
//! `next start`; here is what needs no server.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use next_rs_image::{Format, Job, transform};
use serde_json::{Value, json};

fn job(from: Format, to: Format, width: u32) -> Job {
    Job {
        from,
        to,
        width,
        quality: 75,
        max_input_pixels: 1_000_000,
        mozjpeg: true,
        seconds: 0,
        threads: 1,
    }
}

/// The sources that `scripts/oracle.sh regen` made, and the sizes that Next.js gives their results.
fn sizes() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/images/rules/expected.images.json");
    let golden: Value = serde_json::from_slice(&std::fs::read(path).expect("a golden"))
        .expect("JSON of scripts/oracle.sh");
    golden["sizes"].as_array().expect("a list").clone()
}

fn source(case: &Value, kind: &str) -> Vec<u8> {
    let text = case[kind]["source"].as_str().expect("text");
    STANDARD.decode(text).expect("base64")
}

const KINDS: [(&str, Format); 3] = [
    ("png", Format::Png),
    ("jpg", Format::Jpeg),
    ("webp", Format::Webp),
];

#[test]
fn cac_7_the_size_of_a_result_is_that_of_next_js() {
    let mut wrong = vec![];
    for case in sizes() {
        for (kind, format) in KINDS {
            let to = u32::try_from(case["to"].as_u64().expect("a width")).expect("a width");
            // The size of a PNG is easy to read.
            let made = transform(&source(&case, kind), &job(format, Format::Png, to));
            let size = made.map(|png| {
                let side = |at| u32::from_be_bytes(*png[at..].first_chunk().expect("a header"));
                json!([side(16), side(20)])
            });
            if size.as_ref() != Ok(&case[kind]["size"]) {
                let [w, h, o] = ["width", "height", "orientation"].map(|name| &case[name]);
                let want = &case[kind]["size"];
                wrong.push(format!("{kind} {w}x{h} o{o} to {to}: {size:?}, not {want}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn cac_7_every_format_can_be_written() {
    let png = source(&sizes()[0], "png");
    for to in [
        Format::Webp,
        Format::Avif,
        Format::Jpeg,
        Format::Png,
        Format::Gif,
    ] {
        let made = transform(&png, &job(Format::Png, to, 64)).expect("an image");
        assert_eq!(Format::detect(&made), Some(to));
        // And read again.
        transform(&made, &job(to, Format::Png, 64)).expect("an image");
    }
}

/// `jpeg({ mozjpeg })` of sharp: such a JPEG is progressive, and a plain one is not.
#[test]
fn cac_7_img_opt_mozjpeg_chooses_the_kind_of_jpeg() {
    let png = source(&sizes()[0], "png");
    let has = |jpeg: &[u8], marker: u8| jpeg.windows(2).any(|two| two == [0xff, marker]);
    for mozjpeg in [true, false] {
        let job = Job {
            mozjpeg,
            ..job(Format::Png, Format::Jpeg, 64)
        };
        let jpeg = transform(&png, &job).expect("an image");
        assert_eq!((has(&jpeg, 0xc2), has(&jpeg, 0xc0)), (mozjpeg, !mozjpeg));
    }
}

/// Next.js sends the source when sharp fails, so a part of a picture must be an error too.
#[test]
fn sec_7_a_damaged_source_is_an_error() {
    let case = sizes().pop().expect("a case");
    for (kind, format) in KINDS {
        let whole = source(&case, kind);
        for length in [0, 11, 20, whole.len() / 2] {
            let made = transform(&whole[..length], &job(format, Format::Webp, 64));
            assert!(made.is_err(), "{kind} of {length} bytes");
        }
    }
}

#[test]
fn sec_7_a_source_with_too_many_pixels_is_not_decoded() {
    let case = sizes().pop().expect("a case");
    for (kind, format) in KINDS {
        let job = Job {
            max_input_pixels: 641 * 479 - 1,
            ..job(format, Format::Webp, 64)
        };
        let error = transform(&source(&case, kind), &job).expect_err("too large");
        assert_eq!(error, "image size 641x479 not allowed");
    }
}

/// sharp takes 0 for no limit, and Next.js passes `experimental.imgOptMaxInputPixels` on as it is.
#[test]
fn sec_7_a_limit_of_zero_pixels_is_no_limit() {
    let png = source(&sizes()[0], "png");
    for to in [Format::Avif, Format::Gif, Format::Webp] {
        let job = Job {
            max_input_pixels: 0,
            ..job(Format::Png, to, 64)
        };
        let made = transform(&png, &job).expect("an image");
        transform(&made, &Job { from: to, ..job }).expect("an image");
    }
}

fn png(width: u32, height: u32, pixel: impl Fn(u32) -> [u8; 3]) -> Vec<u8> {
    let mut file = vec![];
    let mut encoder = png::Encoder::new(&mut file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().expect("a header");
    let pixels: Vec<u8> = (0..width * height).flat_map(pixel).collect();
    writer.write_image_data(&pixels).expect("pixels");
    writer.finish().expect("a file");
    file
}

/// A sample that takes every n-th pixel sees only some of the columns.
#[test]
fn cac_7_a_regular_pattern_keeps_its_colors() {
    let colors = [[255, 0, 0], [0, 255, 0], [0, 0, 255]];
    let file = png(1200, 900, |i| colors[i as usize % 3]);
    let job = Job {
        max_input_pixels: 0,
        ..job(Format::Png, Format::Png, 1200)
    };
    let made = transform(&file, &job).expect("an image");
    let reader = png::Decoder::new(std::io::Cursor::new(made)).read_info();
    let palette = reader.expect("a PNG").info().palette.clone();
    let palette = palette.expect("a palette").into_owned();
    for color in colors {
        let has_color = palette.as_chunks().0.contains(&color);
        assert!(has_color, "{color:?}: {palette:?}");
    }
}

/// A few pixels hardly change the mean error, and still are a red word or a sign.
#[test]
fn cac_7_small_details_keep_their_colors() {
    const WIDTH: u32 = 1200;
    let colors = [[255, 0, 0], [0, 170, 0], [0, 0, 255]];
    // Gray lines on white, as a page of text, and three squares of 12x12.
    let file = png(WIDTH, 1000, |i| {
        let (x, y) = (i % WIDTH, i / WIDTH);
        let square = y.checked_sub(50).map(|y| (y / 20, y % 20));
        match square {
            Some((n @ 0..=2, 0..12)) if (900..912).contains(&x) => colors[n as usize],
            _ if y % 20 < 9 && x < 800 => [(x * 7 + y * 13).to_le_bytes()[0]; 3],
            _ => [255; 3],
        }
    });
    for quality in [50, 75] {
        let job = Job {
            max_input_pixels: 0,
            quality,
            ..job(Format::Png, Format::Png, WIDTH)
        };
        let made = transform(&file, &job).expect("an image");
        let reader = png::Decoder::new(std::io::Cursor::new(made)).read_info();
        let palette = reader.expect("a PNG").info().palette.clone();
        let palette = palette.expect("a palette").into_owned();
        for color in colors {
            let is_near = |c: &[u8; 3]| c.iter().zip(color).all(|(a, b)| a.abs_diff(b) < 45);
            let has_color = palette.as_chunks().0.iter().any(is_near);
            assert!(has_color, "{color:?} at {quality}: {palette:?}");
        }
    }
}
