//! Fewer colors, for PNG and GIF.

use super::Error;
use super::pixels::{Image, add_alpha};

pub(super) struct Indexed {
    /// RGBA.
    pub(super) palette: Vec<[u8; 4]>,
    pub(super) indices: Vec<u8>,
}

/// The mean squared error `libimagequant` 2.4, which sharp uses, allows at a quality
/// (`quality_to_mse`), scaled to our [`palette_error`] so that the number of colors is alike.
pub(super) fn allowed_error(quality: u8) -> f32 {
    const SCALE: f32 = 19_000.0;
    let quality = f32::from(quality.min(100));
    let fudge = (0.016 / (0.001 + quality) - 0.001).max(0.0);
    SCALE * (fudge + 2.5 / (210.0 + quality).powf(1.2) * (100.1 - quality) / 100.0)
}

/// Reduces the image to as many colors, up to 256, as the quality takes.
pub(super) fn quantize(image: &Image, quality: u8) -> Result<Indexed, Error> {
    let rgba;
    let pixels = if image.layout.has_alpha() {
        &image.data
    } else {
        rgba = add_alpha(&image.data);
        &rgba
    };
    let error = |error| format!("quantize: {error:?}");
    let source =
        quantizr::Image::new(pixels, image.width as usize, image.height as usize).map_err(error)?;
    // Each step of the search below goes through all colors, so a large image shows only some of its pixels.
    let shown = every(pixels, 1 << 20);
    let shown = quantizr::Image::new(shown.as_flattened(), shown.len(), 1).map_err(error)?;
    let mut histogram = quantizr::Histogram::new();
    histogram.add_image(&shown);
    let with_colors = |count: u32| -> Result<_, Error> {
        let mut options = quantizr::Options::default();
        options
            .set_max_colors(i32::try_from(count).unwrap_or(256))
            .map_err(error)?;
        Ok(quantizr::QuantizeResult::quantize_histogram(
            &histogram, &options,
        ))
    };
    let mut result = with_colors(256)?;
    let allowed = allowed_error(quality);
    let sample: Vec<_> = every(pixels, 8192).into_iter().map(premultiplied).collect();
    // A few pixels hardly change the mean, and still are a red word or a sign. So no color may move far.
    let all: Vec<_> = colors(&result).into_iter().map(premultiplied).collect();
    // The fewest colors that stay below the allowed error.
    let (mut too_few, mut enough) = (1, result.get_palette().count.clamp(2, 256));
    if palette_error(&sample, &colors(&result)) <= allowed {
        while enough - too_few > 1 + enough / 16 {
            let count = u32::midpoint(too_few, enough);
            let candidate = with_colors(count)?;
            let palette = colors(&candidate);
            let farthest = distances(&all, &palette).into_iter().fold(0.0, f32::max);
            if farthest <= FARTHEST && palette_error(&sample, &palette) <= allowed {
                enough = count;
                result = candidate;
            } else {
                too_few = count;
            }
        }
    }
    let mut indices = vec![0; image.width as usize * image.height as usize];
    result.remap_image(&source, &mut indices).map_err(error)?;
    Ok(Indexed {
        palette: colors(&result),
        indices,
    })
}

pub(super) fn colors(result: &quantizr::QuantizeResult) -> Vec<[u8; 4]> {
    let palette = result.get_palette();
    let count = usize::try_from(palette.count).unwrap_or(0).min(256);
    palette
        .entries
        .iter()
        .take(count)
        .map(|c| [c.r, c.g, c.b, c.a])
        .collect()
}

/// At most `count` pixels from all over the image.
fn every(rgba: &[u8], count: usize) -> Vec<[u8; 4]> {
    let pixels = rgba.as_chunks().0;
    let step = pixels.len().div_ceil(count).max(1);
    // One of each group, and not always the same one: a pattern with the same period would lose colors.
    let mut random = 1_u32;
    let one = |group: &[[u8; 4]]| {
        // xorshift32, so that the same image always gives the same result.
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        group[random as usize % group.len()]
    };
    pixels.chunks(step).map(one).collect()
}

pub(super) fn premultiplied([r, g, b, a]: [u8; 4]) -> [f32; 4] {
    let alpha = f32::from(a) / 255.0;
    [
        f32::from(r) * alpha,
        f32::from(g) * alpha,
        f32::from(b) * alpha,
        f32::from(a),
    ]
}

/// How far a color may move, as a squared distance: about 40 of 255 in one channel.
const FARTHEST: f32 = 1500.0;

/// The mean of the squared distances from the pixels to the nearest color of the palette.
pub(super) fn palette_error(sample: &[[f32; 4]], palette: &[[u8; 4]]) -> f32 {
    let count = u16::try_from(sample.len()).unwrap_or(u16::MAX).max(1);
    distances(sample, palette).iter().sum::<f32>() / f32::from(count)
}

/// The squared distance from each pixel to the nearest color of the palette.
fn distances(sample: &[[f32; 4]], palette: &[[u8; 4]]) -> Vec<f32> {
    let palette: Vec<_> = palette.iter().copied().map(premultiplied).collect();
    let distance =
        |a: &[f32; 4], b: &[f32; 4]| a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
    let nearest = |pixel| {
        palette
            .iter()
            .map(|color| distance(pixel, color))
            .fold(f32::INFINITY, f32::min)
    };
    sample.iter().map(nearest).collect()
}
