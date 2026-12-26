//! AVIF, with an encoder in Rust whose quality is set to look like that of sharp.

use heifer_av1_enc::encoder::{ChromaFormat, EncoderConfig, Planes, SpeedPreset, encode_image};

use super::color::to_byte;
use super::pixels::{Image, average};
use super::{Error, Job, encode_error};

/// An image with more pixels for each thread gets the fast preset of the encoder: a third of the time, and
/// files of photos that are about 11% larger. For a million pixels the other preset took up to 6.5 s of
/// processor time for photos (`bench/avif.mjs`) and 7.5 s for noise, of the 42 s that
/// `Job::processor_seconds` gives each thread.
const FAST_ABOVE: usize = 1_000_000;

/// The quantizer index at which `heifer-av1-enc` comes as near to the source as sharp does with
/// `avif({ quality, effort: 3 })`, by PSNR and SSIM: the least squares fit to 20 photos, drawings and
/// pages of text at 3 widths and 4 qualities.
fn av1_quantizer(sharp_quality: f32, detail: f32) -> u8 {
    to_byte(197.8 - 2.124 * sharp_quality + 32.3 * (detail + 0.5).ln()).max(1)
}

/// How much texture there is, which hides errors: the mean difference between neighbors, in 8-bit steps, of
/// 10-bit luma. The edge of a letter counts no more than a difference of 8, because it hides nothing.
fn detail(luma: &[u16], width: usize) -> f32 {
    const MOST: u16 = 8 * 1023 / 255;
    let sum = |a: &[u16], b: &[u16]| {
        let differences = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b).min(MOST));
        differences.map(u64::from).sum::<u64>()
    };
    let (mut total, mut count) = (0, 0);
    let mut above: Option<&[u16]> = None;
    for row in luma.chunks_exact(width.max(1)) {
        total += sum(row, &row[1..]);
        count += row.len() - 1;
        if let Some(above) = above {
            total += sum(row, above);
            count += row.len();
        }
        above = Some(row);
    }
    #[expect(clippy::cast_precision_loss, reason = "an average")]
    let mean = total as f32 / count.max(1) as f32;
    mean * (255.0 / 1023.0)
}

/// The thorough way only when the threads have the time for it.
fn speed(width: u32, height: u32, has_alpha: bool, threads: usize) -> SpeedPreset {
    // The transparency is a picture of its own.
    let pictures = 1 + usize::from(has_alpha);
    if width as usize * height as usize * pictures > FAST_ABOVE * threads {
        SpeedPreset::Fast
    } else {
        SpeedPreset::Thorough
    }
}

pub(super) fn encode_avif(image: &Image, job: &Job) -> Result<Vec<u8>, Error> {
    // The quality Next.js gives sharp.
    let quality = (f32::from(job.quality) * 50.0 / 80.0).round().max(1.0);
    let config = EncoderConfig::default()
        .with_full_range(true)
        .with_speed(speed(
            image.width,
            image.height,
            image.layout.has_alpha(),
            job.threads,
        ))
        .with_threads(job.threads);

    let mut cleaned;
    let (pixels, channels) = if image.layout.has_alpha() {
        cleaned = image.data.clone();
        smooth_invisible(&mut cleaned, image.width as usize);
        (&cleaned, 4)
    } else {
        (&image.data, 3)
    };
    // 10 bits cost nothing and band less, as in ravif and sharp's `bitdepth: 10`.
    let count = pixels.len() / channels;
    let (mut y, mut cb, mut cr) = (
        Vec::with_capacity(count),
        Vec::with_capacity(count),
        Vec::with_capacity(count),
    );
    for pixel in pixels.chunks_exact(channels) {
        let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|v| f32::from(v) * (1023.0 / 255.0));
        // BT.601, full range, 4:4:4.
        let luma = 0.299 * r + 0.587 * g + 0.114 * b;
        y.push(to_ten_bits(luma));
        cb.push(to_ten_bits((b - luma) * (0.5 / (1.0 - 0.114)) + 512.0));
        cr.push(to_ten_bits((r - luma) * (0.5 / (1.0 - 0.299)) + 512.0));
    }
    let planes = Planes {
        y: &y,
        chroma: Some((&cb, &cr)),
        bit_depth: 10,
    };
    let config = config.with_base_q_idx(av1_quantizer(quality, detail(&y, image.width as usize)));
    let color_config = config
        .with_chroma_format(ChromaFormat::Yuv444)
        .with_colour((1, 13, 6));
    let color =
        encode_image(image.width, image.height, planes, &color_config).map_err(encode_error)?;
    let alpha = if channels == 4 {
        let alpha: Vec<u16> = pixels
            .iter()
            .skip(3)
            .step_by(4)
            .map(|&a| u16::from(a) << 2 | u16::from(a) >> 6)
            .collect();
        let planes = Planes {
            y: &alpha,
            chroma: None,
            bit_depth: 10,
        };
        let config = config.with_chroma_format(ChromaFormat::Monochrome);
        Some(
            encode_image(image.width, image.height, planes, &config)
                .map_err(encode_error)?
                .data,
        )
    } else {
        None
    };
    Ok(avif_serialize::Aviffy::new()
        .set_color_primaries(avif_serialize::constants::ColorPrimaries::Bt709)
        .set_transfer_characteristics(avif_serialize::constants::TransferCharacteristics::Srgb)
        .set_matrix_coefficients(avif_serialize::constants::MatrixCoefficients::Bt601)
        .set_full_color_range(true)
        .set_seq_profile(color.profile)
        .set_chroma_subsampling((false, false))
        .to_vec(&color.data, alpha.as_deref(), image.width, image.height, 10))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Clamped.
pub(super) fn to_ten_bits(value: f32) -> u16 {
    value.round().clamp(0.0, 1023.0) as u16
}

/// Gives pixels nobody can see the mean color of what is visible near them. An encoder would spend
/// bits on their noise.
pub(super) fn smooth_invisible(rgba: &mut [u8], width: usize) {
    const BLOCK: usize = 8;
    /// Up to this alpha a pixel gets the mean color, from `VISIBLE` on it keeps its own.
    const INVISIBLE: u32 = 4;
    const VISIBLE: u32 = 16;
    let mut mean = [0; 3];
    for rows in rgba.chunks_mut(width * 4 * BLOCK) {
        for x in (0..width).step_by(BLOCK) {
            let columns = x * 4..(x + BLOCK).min(width) * 4;
            let mut sums = [0; 4];
            let mut invisible = false;
            for row in rows.chunks_exact(width * 4) {
                for pixel in row[columns.clone()].as_chunks::<4>().0 {
                    let alpha = u32::from(pixel[3]);
                    invisible |= alpha < VISIBLE;
                    for (sum, &value) in sums.iter_mut().zip(&pixel[..3]) {
                        *sum += u32::from(value) * alpha;
                    }
                    sums[3] += alpha;
                }
            }
            // A block with next to nothing visible goes on with the color of the block before.
            if sums[3] > INVISIBLE * 64 {
                mean = [sums[0], sums[1], sums[2]].map(|sum| average(sum, sums[3]));
            }
            if !invisible {
                continue;
            }
            for row in rows.chunks_exact_mut(width * 4) {
                for pixel in row[columns.clone()].as_chunks_mut::<4>().0 {
                    let own = u32::from(pixel[3]).clamp(INVISIBLE, VISIBLE) - INVISIBLE;
                    let range = VISIBLE - INVISIBLE;
                    for (value, &mean) in pixel.iter_mut().zip(&mean) {
                        *value = average(
                            u32::from(*value) * own + u32::from(mean) * (range - own),
                            range,
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The threads are those of the job. In a container with a CPU limit, a process that may not open files
    /// counts all processors of the machine, and a large image that takes the slow way there is never done.
    #[test]
    fn cac_7_only_an_avif_with_many_pixels_for_each_thread_is_made_the_fast_way() {
        let is_fast = |width, height, threads| {
            matches!(speed(width, height, false, threads), SpeedPreset::Fast)
        };
        // What most pages ask for has the better way on one processor too.
        assert!(!is_fast(1200, 800, 1));
        // Transparency is a second picture.
        assert!(matches!(speed(1200, 800, true, 1), SpeedPreset::Fast));
        assert_eq!(
            [1, 2, 4, 8].map(|threads| is_fast(1920, 1280, threads)),
            [true, true, false, false]
        );
        assert_eq!(
            [1, 8].map(|threads| is_fast(3840, 2880, threads)),
            [true, true]
        );
    }
}
