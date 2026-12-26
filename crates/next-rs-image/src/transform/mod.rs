//! The pixels: what `optimizeImage` (`image-optimizer/sharp.js`) does with sharp. Decode, turn upright, convert
//! to sRGB, shrink to a width, encode without metadata.
//!
//! It runs in a process that ends with the image (`next-rs optimize-image`). So nothing here watches the
//! clock, and a panic of a codec costs one image.

mod avif;
mod color;
mod decode;
mod encode;
mod exif;
mod palette;
mod pixels;
mod size;

use std::fmt;

use crate::{Format, has_mini_box};

/// What to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub from: Format,
    pub to: Format,
    /// Largest width of the result. A smaller image does not grow.
    pub width: u32,
    /// 1 to 100, the scale of sharp's WebP and JPEG encoders.
    pub quality: u8,
    pub max_input_pixels: u64,
    /// `experimental.imgOptMozjpeg`: a smaller JPEG that takes longer.
    pub mozjpeg: bool,
    /// `experimental.imgOptTimeoutInSeconds`, or 0 for no limit. The process that makes the image keeps to it.
    pub seconds: u64,
}

/// Why there is no image. The server sends the source then, as Next.js does.
type Error = String;

fn decode_error(error: impl fmt::Display) -> Error {
    format!("decode: {error}")
}

fn encode_error(error: impl fmt::Display) -> Error {
    format!("encode: {error}")
}

/// How many threads make an image. Only AVIF uses more than one. `getSharp` takes half of the processors too.
#[must_use]
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).clamp(1, 8))
}

/// Makes the image that `job` describes.
///
/// # Errors
///
/// When the source is damaged, too large, or of a kind that sharp does not read either.
pub fn transform(input: &[u8], job: &Job) -> Result<Vec<u8>, String> {
    if job.from == Format::Avif && has_mini_box(input) {
        return Err("decode: an AVIF with a mini box".into());
    }
    // sharp takes 0 for no limit.
    let job = &Job {
        max_input_pixels: match job.max_input_pixels {
            0 => u64::MAX,
            limit => limit,
        },
        ..job.clone()
    };
    let decode::Decoded {
        reduced,
        icc,
        orientation,
    } = decode::decode(input, job)?;
    let image = color::to_srgb(pixels::resize(reduced)?, icc.as_deref());
    let image = pixels::orient(image, orientation);
    match job.to {
        Format::Webp => encode::encode_webp(&image, job),
        Format::Avif => avif::encode_avif(&image, job),
        Format::Png => encode::encode_png(&image, job),
        Format::Jpeg => encode::encode_jpeg(&image, job),
        Format::Gif => encode::encode_gif(&image),
        _ => Err("encode: not a format that we write".into()),
    }
}
