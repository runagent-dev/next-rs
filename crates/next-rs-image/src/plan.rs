//! What to do with an image: `imageOptimizerTransform` (`image-optimizer/transform.ts`) up to the point
//! where the pixels matter.

use crate::format::{is_animated, u32_be};
use crate::{Format, Job};

/// What to do with a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Send it unchanged.
    AsIs(Format),
    Make {
        from: Format,
        to: Format,
    },
}

/// Decides without decoding a pixel. `wanted` is the format that the browser prefers.
///
/// # Errors
///
/// Returns what to tell the client.
pub fn plan(bytes: &[u8], wanted: Option<Format>, allow_svg: bool) -> Result<Plan, String> {
    let Some(from) = Format::detect(bytes) else {
        return Err("The requested resource isn't a valid image.".into());
    };
    if from == Format::Svg && !allow_svg {
        return Err("\"url\" parameter is valid but image type is not allowed".into());
    }
    if from == Format::Png && has_too_many_chunks(bytes) {
        return Err("Invalid PNG: too many chunks".into());
    }
    // `BYPASS_TYPES`. sharp cannot read JPEG 2000 either, and then the original goes out too.
    let is_known = matches!(
        from,
        Format::Avif | Format::Webp | Format::Png | Format::Jpeg | Format::Gif
    );
    if !is_known || is_animated(bytes) {
        return Ok(Plan::AsIs(from));
    }
    let to = wanted.unwrap_or(match from {
        // Browsers that know these formats say so.
        Format::Webp | Format::Avif => Format::Jpeg,
        other => other,
    });
    Ok(Plan::Make { from, to })
}

/// `validatePngChunks`: a decoder handles every chunk in front of the pixels.
fn has_too_many_chunks(bytes: &[u8]) -> bool {
    const BEFORE_PIXELS: usize = 1000;
    const ANIMATION: usize = 100_000;
    let (mut has_control, mut has_pixels, mut has_frame) = (false, false, false);
    let mut previous: &[u8] = b"";
    let mut at = 8;
    let mut count = 0;
    while let (Some(length), Some(kind)) = (u32_be(bytes, at), bytes.get(at + 4..at + 8)) {
        let next = at + length as usize + 12;
        let is_pixels = kind == b"IDAT";
        let ends = is_pixels && (!has_control || !matches!(previous, b"fcTL" | b"IDAT"));
        if !has_pixels {
            if next > bytes.len() || (is_pixels && (ends || has_frame)) {
                return false;
            }
            has_pixels = is_pixels;
        }
        if count == if has_pixels { ANIMATION } else { BEFORE_PIXELS } {
            return true;
        }
        if has_pixels && (ends || kind == b"fdAT") {
            return false;
        }
        has_frame |= kind == b"fdAT";
        has_control |= kind == b"acTL";
        previous = kind;
        at = next;
        count += 1;
    }
    false
}

/// The name of the command that `Job::to_args` is for.
pub const COMMAND: &str = "optimize-image";

impl Job {
    /// How much processor time the image may use, in seconds. The time limit of sharp ends before the encoder
    /// starts, so the encoder gets as much again, and the one for AVIF, which takes the longest, five times
    /// as much.
    #[must_use]
    pub fn processor_seconds(&self) -> u64 {
        let share = if self.to == Format::Avif { 6 } else { 2 };
        self.seconds.saturating_mul(share * self.threads as u64)
    }

    /// How long all of it may take, in seconds. One thread gets its processor time also when it has to share.
    #[must_use]
    pub fn clock_seconds(&self) -> u64 {
        let share = if self.to == Format::Avif { 12 } else { 4 };
        self.seconds.saturating_mul(share)
    }

    #[must_use]
    pub fn to_args(&self) -> Vec<String> {
        vec![
            self.from.extension().to_owned(),
            self.to.extension().to_owned(),
            self.width.to_string(),
            self.quality.to_string(),
            self.max_input_pixels.to_string(),
            self.mozjpeg.to_string(),
            self.seconds.to_string(),
            self.threads.to_string(),
        ]
    }

    #[must_use]
    pub fn from_args(args: &[&str]) -> Option<Self> {
        let [
            from,
            to,
            width,
            quality,
            max_input_pixels,
            mozjpeg,
            seconds,
            threads,
        ] = args
        else {
            return None;
        };
        Some(Self {
            from: Format::from_extension(from)?,
            to: Format::from_extension(to)?,
            width: width.parse().ok()?,
            quality: quality.parse().ok()?,
            max_input_pixels: max_input_pixels.parse().ok()?,
            mozjpeg: mozjpeg.parse().ok()?,
            seconds: seconds.parse().ok()?,
            threads: threads.parse().ok().filter(|count| *count > 0)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec_7_a_job_survives_the_command_line() {
        let job = Job {
            from: Format::Png,
            to: Format::Avif,
            width: 640,
            quality: 75,
            max_input_pixels: 268_402_689,
            mozjpeg: true,
            seconds: 7,
            threads: 2,
        };
        let args = job.to_args();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(Job::from_args(&args), Some(job));
        assert_eq!(Job::from_args(&args[1..]), None);
    }

    /// A photo of 3840x2880 with much detail took 24 s of processor time on one thread, and sharp 89 s.
    #[test]
    fn cac_7_a_large_avif_has_the_time_it_needs_on_one_processor() {
        let args = ["jpeg", "avif", "3840", "75", "0", "true", "7", "1"];
        let avif = Job::from_args(&args).expect("a job");
        assert!(
            avif.processor_seconds() > 24 * 3 / 2
                && avif.clock_seconds() > avif.processor_seconds()
        );
        let webp = Job {
            to: Format::Webp,
            ..avif
        };
        assert_eq!((webp.processor_seconds(), webp.clock_seconds()), (14, 28));
    }
}
