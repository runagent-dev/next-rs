//! WebP, JPEG, PNG and GIF. Every encoder gets RGB or RGBA.

use super::palette::{Indexed, quantize};
use super::pixels::{Image, average};
use super::{Error, Job, encode_error};

pub(super) fn encode_webp(image: &Image, job: &Job) -> Result<Vec<u8>, Error> {
    let encoder = if image.layout.has_alpha() {
        webpx::Encoder::new_rgba(&image.data, image.width, image.height)
    } else {
        webpx::Encoder::new_rgb(&image.data, image.width, image.height)
    };
    encoder
        .quality(f32::from(job.quality))
        .method(4)
        .encode(webpx::Unstoppable)
        .map_err(encode_error)
}

pub(super) fn encode_jpeg(image: &Image, job: &Job) -> Result<Vec<u8>, Error> {
    let flattened;
    let pixels = if image.layout.has_alpha() {
        // On black, as libvips does.
        flattened = image
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]].map(|v| average(u32::from(v) * u32::from(p[3]), 255)))
            .collect::<Vec<u8>>();
        &flattened
    } else {
        &image.data
    };
    let mut encoder = mozjpeg::Compress::new(mozjpeg::ColorSpace::JCS_RGB);
    encoder.set_size(image.width as usize, image.height as usize);
    if !job.mozjpeg {
        // A plain JPEG, as libjpeg-turbo makes it.
        encoder.set_fastest_defaults();
        encoder.set_optimize_coding(true);
    }
    encoder.set_quality(f32::from(job.quality));
    // libvips keeps to the values that every decoder must know, and the call above does not. They matter at
    // low qualities, where larger ones leave no color. 70 is where the tables of mozjpeg reach that limit.
    if job.quality < 70 {
        use mozjpeg::qtable::{AnnexK_Chroma, AnnexK_Luma, NRobidoux};
        let (luma, chroma) = if job.mozjpeg {
            (&NRobidoux, &NRobidoux)
        } else {
            (&AnnexK_Luma, &AnnexK_Chroma)
        };
        let quality = f32::from(job.quality);
        encoder.set_luma_qtable(&luma.scaled(quality, quality));
        encoder.set_chroma_qtable(&chroma.scaled(quality, quality));
    }
    let mut encoder = encoder.start_compress(Vec::new()).map_err(encode_error)?;
    encoder.write_scanlines(pixels).map_err(encode_error)?;
    encoder.finish().map_err(encode_error)
}

pub(super) fn encode_png(image: &Image, job: &Job) -> Result<Vec<u8>, Error> {
    let Indexed { palette, indices } = quantize(image, job.quality)?;
    let (depth, bits) = match palette.len() {
        0..=2 => (png::BitDepth::One, 1),
        3..=4 => (png::BitDepth::Two, 2),
        5..=16 => (png::BitDepth::Four, 4),
        _ => (png::BitDepth::Eight, 8),
    };
    let mut result = Vec::new();
    let mut encoder = png::Encoder::new(&mut result, image.width, image.height);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_depth(depth);
    encoder.set_deflate_compression(png::DeflateCompression::Level(6));
    encoder.set_filter(png::Filter::NoFilter);
    encoder.set_palette(
        palette
            .iter()
            .flat_map(|c| [c[0], c[1], c[2]])
            .collect::<Vec<u8>>(),
    );
    if palette.iter().any(|c| c[3] != 255) {
        encoder.set_trns(palette.iter().map(|c| c[3]).collect::<Vec<u8>>());
    }
    let packed;
    let data = if bits == 8 {
        &indices
    } else {
        packed = indices
            .chunks_exact(image.width as usize)
            .flat_map(|row| row.chunks(8 / bits).map(|pixels| pack(pixels, bits)))
            .collect::<Vec<u8>>();
        &packed
    };
    let mut writer = encoder.write_header().map_err(encode_error)?;
    writer.write_image_data(data).map_err(encode_error)?;
    writer.finish().map_err(encode_error)?;
    Ok(result)
}

/// Puts up to 8 / `bits` palette indices in a byte, the first one in the high bits.
pub(super) fn pack(pixels: &[u8], bits: usize) -> u8 {
    pixels
        .iter()
        .enumerate()
        .fold(0, |byte, (i, &pixel)| byte | pixel << (8 - bits * (i + 1)))
}

pub(super) fn encode_gif(image: &Image) -> Result<Vec<u8>, Error> {
    let side = |length| u16::try_from(length).map_err(encode_error);
    let (width, height) = (side(image.width)?, side(image.height)?);
    // GIF pixels are transparent or not.
    let mut opaque = Image {
        data: image.data.clone(),
        ..*image
    };
    if image.layout.has_alpha() {
        for pixel in opaque.data.as_chunks_mut::<4>().0 {
            if pixel[3] < 128 {
                pixel.fill(0);
            } else {
                pixel[3] = 255;
            }
        }
    }
    let Indexed { palette, indices } = quantize(&opaque, 100)?;
    let transparent = palette.iter().position(|c| c[3] < 128);
    let frame = gif::Frame {
        width,
        height,
        transparent: transparent.and_then(|index| u8::try_from(index).ok()),
        buffer: indices.into(),
        ..gif::Frame::default()
    };
    let colors: Vec<u8> = palette.iter().flat_map(|c| [c[0], c[1], c[2]]).collect();
    let mut encoder =
        gif::Encoder::new(Vec::new(), width, height, &colors).map_err(encode_error)?;
    encoder.write_frame(&frame).map_err(encode_error)?;
    encoder.into_inner().map_err(encode_error)
}
