//! How large a source may be, and how large its result gets.

use super::{Error, Job};

/// `MAX_PNG_DIMENSION` of Next.js (`image-optimizer/transform.js`), used for every type.
pub(super) const MAX_SIDE: u32 = 65_535;

/// Fails unless the size is one we accept to allocate pixels for.
pub(super) fn check_size(width: u64, height: u64, job: &Job) -> Result<(u32, u32), Error> {
    let error = format!("image size {width}x{height} not allowed");
    if width == 0 || height == 0 || width.saturating_mul(height) > job.max_input_pixels {
        return Err(error);
    }
    match (u32::try_from(width), u32::try_from(height)) {
        (Ok(w), Ok(h)) if w <= MAX_SIDE && h <= MAX_SIDE => Ok((w, h)),
        _ => Err(error),
    }
}

/// How far to shrink an image as it is stored, before its orientation is applied.
#[derive(Clone, Copy, Debug)]
pub(super) struct Target {
    pub(super) width: u32,
    pub(super) height: u32,
    /// Source pixels per result pixel, at least 1.
    pub(super) shrink_x: f64,
    pub(super) shrink_y: f64,
}

impl Target {
    /// `ResolveShrink` of sharp (`src/common.cc`) for a width, no height and `withoutEnlargement`.
    pub(super) fn new(width: u32, height: u32, orientation: u8, job: &Job) -> Self {
        let displayed_width = if orientation >= 5 { height } else { width };
        let shrink = (f64::from(displayed_width) / f64::from(job.width.max(1))).max(1.0);
        // An axis never gets shorter than a pixel.
        let (shrink_x, shrink_y) = (shrink.min(width.into()), shrink.min(height.into()));
        let side = |length: u32, shrink| round(f64::from(length) / shrink).max(1);
        Self {
            width: side(width, shrink_x),
            height: side(height, shrink_y),
            shrink_x,
            shrink_y,
        }
    }

    /// libvips lets libwebp scale (`webp2vips.c`), and rounds the size with `VIPS_RINT` there: half
    /// a pixel goes to the even side instead of up.
    pub(super) fn with_ties_to_even(self, width: u32, height: u32) -> Self {
        let side = |length: u32, shrink: f64| {
            round((f64::from(length) * (1.0 / shrink)).round_ties_even()).max(1)
        };
        Self {
            width: side(width, self.shrink_x),
            height: side(height, self.shrink_y),
            ..self
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Sides fit easily, and are positive.
pub(super) fn round(value: f64) -> u32 {
    value.round() as u32
}
