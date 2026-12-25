//! Pixels, color profile and orientation of a file. Every decoder checks the size in the header before it
//! allocates pixels.

use std::io::Cursor;

use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::{DecoderOptions, JpegScale};

use super::pixels::{Layout, Reduced, Reducer, reduce};
use super::size::{MAX_SIDE, Target, check_size};
use super::{Error, Job, decode_error, exif, threads};
use crate::Format;

/// Cap of the metadata one image may make a decoder keep.
const MAX_METADATA: usize = 8 << 20;

pub(super) struct Decoded {
    pub(super) reduced: Reduced,
    pub(super) icc: Option<Vec<u8>>,
    pub(super) orientation: u8,
}

pub(super) fn decode(input: &[u8], job: &Job) -> Result<Decoded, Error> {
    match job.from {
        Format::Jpeg => decode_jpeg(input, job),
        Format::Png => decode_png(input, job),
        Format::Webp => decode_webp(input, job),
        Format::Gif => decode_gif(input, job),
        Format::Avif => decode_avif(input, job),
        _ => Err("decode: not a format that has pixels".into()),
    }
}

pub(super) fn decode_jpeg(input: &[u8], job: &Job) -> Result<Decoded, Error> {
    let base = DecoderOptions::default()
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize)
        // sharp's `failOn: 'warning'`: a truncated file is an error.
        .set_strict_mode(true)
        .jpeg_set_max_metadata_size(MAX_METADATA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(input), base);
    decoder.decode_headers().map_err(decode_error)?;
    let (width, height) = decoder.dimensions().ok_or("decode: no size".to_owned())?;
    let (width, height) = check_size(width as u64, height as u64, job)?;
    let icc = decoder.icc_profile();
    let orientation = first_exif(input).map_or(1, exif::orientation);
    let target = Target::new(width, height, orientation, job);
    let scale = jpeg_scale(target.shrink_x.min(target.shrink_y));

    let (layout, color_space) = match decoder.input_colorspace() {
        Some(ColorSpace::Luma) => (Layout::Gray, ColorSpace::Luma),
        Some(ColorSpace::CMYK | ColorSpace::YCCK) => (Layout::Cmyk, ColorSpace::CMYK),
        _ => (Layout::Rgb, ColorSpace::RGB),
    };
    decoder.set_options(
        base.jpeg_set_out_colorspace(color_space)
            .jpeg_set_scale(scale),
    );
    let pixels = decoder.decode().map_err(decode_error)?;
    let (decoded_width, _) = decoder
        .output_dimensions()
        .ok_or("decode: no size".to_owned())?;
    let (width, height, target) = match scale.map(JpegScale::denominator) {
        None => (width, height, target),
        // libvips drops the last column and row of a scaled image when they stand for less than a
        // whole block, and sharp starts over from that size, which can give another height.
        Some(denominator) => {
            let side = |length: u32| (length / u32::try_from(denominator).unwrap_or(1)).max(1);
            let (width, height) = (side(width), side(height));
            (width, height, Target::new(width, height, orientation, job))
        }
    };
    let stride = decoded_width * layout.channels();
    let mut reduced = reduce(&pixels, stride, (width, height), layout, target)?;
    if layout == Layout::Cmyk {
        // Adobe's inverted values; `to_srgb` wants 255 to be full ink, as ICC does.
        for value in &mut reduced.image.data {
            *value = 255 - *value;
        }
    }
    Ok(Decoded {
        reduced,
        icc,
        orientation,
    })
}

/// The EXIF data of a JPEG. When there is more than one block, the first counts, as in libvips; the decoder
/// has the last.
fn first_exif(jpeg: &[u8]) -> Option<&[u8]> {
    const START_OF_SCAN: u8 = 0xda;
    let mut at = 2;
    loop {
        let &[0xff, marker, high, low] = jpeg.get(at..)?.first_chunk()? else {
            return None;
        };
        if marker == 0xff {
            at += 1; // Padding.
            continue;
        }
        let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
        let segment = jpeg.get(at + 4..end)?;
        if marker == 0xe1 && segment.starts_with(b"Exif\0\0") {
            return Some(segment);
        }
        if marker == START_OF_SCAN {
            return None;
        }
        at = end;
    }
}

/// The shrink-on-load sharp picks (`src/pipeline.cc`). For a shrink that starts with 8, 4 or 2 it
/// goes one step down, to avoid "known libjpeg rounding errors".
pub(super) fn jpeg_scale(shrink: f64) -> Option<JpegScale> {
    if shrink >= 9.0 {
        Some(JpegScale::Eighth)
    } else if shrink >= 5.0 {
        Some(JpegScale::Quarter)
    } else if shrink >= 3.0 {
        Some(JpegScale::Half)
    } else {
        None
    }
}

pub(super) fn decode_png(input: &[u8], job: &Job) -> Result<Decoded, Error> {
    let limits = png::Limits {
        bytes: MAX_METADATA,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(input), limits);
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let info = decoder.read_header_info().map_err(decode_error)?;
    let (width, height) = check_size(info.width.into(), info.height.into(), job)?;
    // Room for one row, which the decoder counts too.
    let row = info.raw_row_length().saturating_mul(4);
    decoder.set_limits(png::Limits {
        bytes: MAX_METADATA.saturating_add(row),
    });
    let mut reader = decoder.read_info().map_err(decode_error)?;
    let icc = reader.info().icc_profile.as_deref().map(<[u8]>::to_vec);
    let orientation = reader
        .info()
        .exif_metadata
        .as_deref()
        .map_or(1, exif::orientation);
    let target = Target::new(width, height, orientation, job);
    let layout = match reader.output_color_type().0 {
        png::ColorType::Grayscale => Layout::Gray,
        png::ColorType::GrayscaleAlpha => Layout::GrayAlpha,
        png::ColorType::Rgb => Layout::Rgb,
        png::ColorType::Rgba => Layout::Rgba,
        png::ColorType::Indexed => return Err("decode: palette not expanded".to_owned()),
    };
    let reduced = if reader.info().interlaced {
        let mut pixels = zeroed(width, height, layout.channels())?;
        reader.next_frame(&mut pixels).map_err(decode_error)?;
        reduce(
            &pixels,
            width as usize * layout.channels(),
            (width, height),
            layout,
            target,
        )?
    } else {
        let mut reducer = Reducer::new(width, height, layout, target)?;
        for _ in 0..height {
            let row = reader.next_row().map_err(decode_error)?;
            reducer.push(row.ok_or("decode: missing rows".to_owned())?.data());
        }
        reducer.finish()?
    };
    Ok(Decoded {
        reduced,
        icc,
        orientation,
    })
}

pub(super) fn zeroed(width: u32, height: u32, channels: usize) -> Result<Vec<u8>, Error> {
    let size = width as usize * height as usize * channels;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(size).map_err(decode_error)?;
    pixels.resize(size, 0);
    Ok(pixels)
}

pub(super) fn decode_webp(input: &[u8], job: &Job) -> Result<Decoded, Error> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(input)).map_err(decode_error)?;
    decoder.set_memory_limit(MAX_METADATA);
    let (width, height) = decoder.dimensions();
    let (width, height) = check_size(width.into(), height.into(), job)?;
    // Damaged metadata does not make the pixels unusable.
    let icc = decoder.icc_profile().ok().flatten();
    let orientation = decoder
        .exif_metadata()
        .ok()
        .flatten()
        .map_or(1, |exif| exif::orientation(&exif));
    let target = Target::new(width, height, orientation, job);
    let target = target.with_ties_to_even(width, height);
    let layout = if decoder.has_alpha() {
        Layout::Rgba
    } else {
        Layout::Rgb
    };
    let mut pixels = zeroed(width, height, layout.channels())?;
    decoder.read_image(&mut pixels).map_err(decode_error)?;
    let reduced = reduce(
        &pixels,
        width as usize * layout.channels(),
        (width, height),
        layout,
        target,
    )?;
    Ok(Decoded {
        reduced,
        icc,
        orientation,
    })
}

pub(super) fn decode_gif(input: &[u8], job: &Job) -> Result<Decoded, Error> {
    let mut decode_options = gif::DecodeOptions::new();
    decode_options.set_color_output(gif::ColorOutput::Indexed);
    let limit = job.max_input_pixels.clamp(1, u64::from(u32::MAX));
    let limit = std::num::NonZeroU64::new(limit).unwrap_or(std::num::NonZeroU64::MIN);
    decode_options.set_memory_limit(gif::MemoryLimit::Bytes(limit));
    let mut decoder = decode_options
        .read_info(Cursor::new(input))
        .map_err(decode_error)?;
    // `libnsgif` trusts no screen that is larger than 2048 or has the size of an old monitor: some programs
    // wrote the size of their own screen. The frame says it then.
    let screen = match [decoder.width(), decoder.height()] {
        [640, 480] | [800, 600] | [1024, 768] | [1280, 1024] | [1600, 1200] => [0, 0],
        [width, height] if width.max(height) > 2048 || width.min(height) == 0 => [0, 0],
        size => size.map(u64::from),
    };
    let mut palette = [[0, 0, 0, 255]; 256];
    let global = decoder.global_palette().map(<[u8]>::to_vec);
    let frame = decoder.read_next_frame().map_err(decode_error)?;
    let frame = frame.ok_or("decode: no frame".to_owned())?;
    // A frame that does not fit makes the picture grow, as in libnsgif.
    let side =
        |screen: u64, start: u16, length: u16| screen.max(u64::from(start) + u64::from(length));
    let (width, height) = check_size(
        side(screen[0], frame.left, frame.width),
        side(screen[1], frame.top, frame.height),
        job,
    )?;
    let target = Target::new(width, height, 1, job);
    let colors = frame
        .palette
        .as_deref()
        .or(global.as_deref())
        .unwrap_or(&[]);
    for (entry, color) in palette.iter_mut().zip(colors.as_chunks::<3>().0) {
        *entry = [color[0], color[1], color[2], 255];
    }
    if let Some(index) = frame.transparent {
        palette[usize::from(index)] = [0; 4];
    }
    // What the frame does not cover. Without a transparent color, the picture has no transparency.
    let empty = [0, 0, 0, if frame.transparent.is_some() { 0 } else { 255 }];
    let mut reducer = Reducer::new(width, height, Layout::Rgba, target)?;
    let mut row = vec![[0; 4]; width as usize];
    for y in 0..height as usize {
        row.fill(empty);
        let line = usize::from(frame.width);
        let start = y.checked_sub(usize::from(frame.top)).map(|y| y * line);
        let indices = start
            .and_then(|start| frame.buffer.get(start..start + line))
            .unwrap_or(&[]);
        for (pixel, &index) in row.iter_mut().skip(usize::from(frame.left)).zip(indices) {
            *pixel = palette[usize::from(index)];
        }
        reducer.push(row.as_flattened());
    }
    Ok(Decoded {
        reduced: reducer.finish()?,
        icc: None,
        orientation: 1,
    })
}

pub(super) fn decode_avif(input: &[u8], job: &Job) -> Result<Decoded, Error> {
    let info = heifer::read_info(input).map_err(decode_error)?;
    let (width, height) = check_size(info.width.into(), info.height.into(), job)?;
    let decode_options = heifer::Options::new()
        .with_max_pixels(job.max_input_pixels)
        .with_max_threads(threads())
        .with_fallback_to_coded_color(true);
    // Applies `irot` and `imir`. sharp looks at a color profile, but not at the primaries and the transfer
    // function that an AVIF can name instead.
    let icc = heifer::read_metadata(input)
        .ok()
        .and_then(|metadata| metadata.icc_profile);
    let image = heifer::decode_rgba8(input, &decode_options).map_err(decode_error)?;
    if (image.width, image.height) != (width, height) {
        return Err("decode: size differs from the header".to_owned());
    }
    let target = Target::new(width, height, 1, job);
    let reduced = reduce(
        &image.data,
        width as usize * 4,
        (width, height),
        Layout::Rgba,
        target,
    )?;
    Ok(Decoded {
        reduced,
        icc,
        orientation: 1,
    })
}
