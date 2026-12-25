//! AVIF, with an encoder in Rust whose quality is set to look like that of sharp.

use heifer_av1_enc::encoder::{ChromaFormat, EncoderConfig, Planes, SpeedPreset, encode_image};

use super::color::to_byte;
use super::pixels::{Image, average};
use super::{Error, Job, encode_error, threads};

/// The quantizer index at which `heifer-av1-enc` comes as near to the source as sharp does with
/// `avif({ quality, effort: 3 })`, by PSNR and SSIM: a line through measurements at 6, 16, 31, 47,
/// 56 and 63.
pub(super) fn av1_quantizer(sharp_quality: f32, detail: f32) -> u8 {
    let adjust = (22.0 * (detail + 0.5).ln() - 32.5).clamp(-30.0, 35.0);
    to_byte(220.0 - 2.05 * sharp_quality + adjust).max(1)
}

/// The mean difference between neighbours, in 8-bit steps, of 10-bit luma.
pub(super) fn detail(luma: &[u16], width: usize) -> f32 {
    let (mut sum, mut count) = (0_u64, 0_u64);
    let mut above: Option<&[u16]> = None;
    for row in luma.chunks_exact(width.max(1)) {
        sum += row
            .windows(2)
            .map(|pair| u64::from(pair[0].abs_diff(pair[1])))
            .sum::<u64>();
        count += row.len() as u64 - 1;
        if let Some(above) = above {
            sum += row
                .iter()
                .zip(above)
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum::<u64>();
            count += row.len() as u64;
        }
        above = Some(row);
    }
    #[expect(clippy::cast_precision_loss, reason = "an average")]
    let mean = sum as f32 / count.max(1) as f32;
    mean * (255.0 / 1023.0)
}

pub(super) fn encode_avif(image: &Image, job: &Job) -> Result<Vec<u8>, Error> {
    // The quality Next.js gives sharp.
    let quality = (f32::from(job.quality) * 50.0 / 80.0).round().max(1.0);
    let config = EncoderConfig::default()
        .with_full_range(true)
        .with_speed(SpeedPreset::Thorough)
        .with_threads(threads());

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
