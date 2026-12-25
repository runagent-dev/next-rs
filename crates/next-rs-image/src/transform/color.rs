//! Colors: everything becomes sRGB.

use moxcms::{
    ColorProfile, DataColorSpace, Layout as IccLayout, RenderingIntent, TransformOptions,
};

use super::pixels::{Image, Layout};

/// Makes the pixels RGB or RGBA in sRGB. A profile that is damaged or does not fit is ignored, as
/// sharp does.
pub(super) fn to_srgb(image: Image, icc: Option<&[u8]>) -> Image {
    if let Some(icc) = icc
        && let Some(data) = apply_profile(&image, icc)
    {
        let layout = if image.layout.has_alpha() {
            Layout::Rgba
        } else {
            Layout::Rgb
        };
        return Image {
            layout,
            data,
            ..image
        };
    }
    let data = match image.layout {
        Layout::Rgb | Layout::Rgba => return image,
        Layout::Gray => image.data.iter().flat_map(|&gray| [gray; 3]).collect(),
        Layout::GrayAlpha => image
            .data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        Layout::Cmyk => image
            .data
            .as_chunks()
            .0
            .iter()
            .copied()
            .flat_map(cmyk_to_rgb)
            .collect(),
    };
    let layout = if image.layout.has_alpha() {
        Layout::Rgba
    } else {
        Layout::Rgb
    };
    Image {
        layout,
        data,
        ..image
    }
}

pub(super) fn apply_profile(image: &Image, icc: &[u8]) -> Option<Vec<u8>> {
    let profile = ColorProfile::new_from_slice(icc).ok()?;
    let (space, from, to) = match image.layout {
        Layout::Gray => (DataColorSpace::Gray, IccLayout::Gray, IccLayout::Rgb),
        Layout::GrayAlpha => (DataColorSpace::Gray, IccLayout::GrayAlpha, IccLayout::Rgba),
        Layout::Rgb => (DataColorSpace::Rgb, IccLayout::Rgb, IccLayout::Rgb),
        Layout::Rgba => (DataColorSpace::Rgb, IccLayout::Rgba, IccLayout::Rgba),
        Layout::Cmyk => (DataColorSpace::Cmyk, IccLayout::Rgba, IccLayout::Rgb),
    };
    if profile.color_space != space {
        return None;
    }
    let options = TransformOptions {
        rendering_intent: RenderingIntent::Perceptual,
        ..TransformOptions::default()
    };
    let srgb = ColorProfile::new_srgb();
    let transform = profile
        .create_transform_8bit(from, &srgb, to, options)
        .ok()?;
    let mut data = vec![0; image.width as usize * image.height as usize * to.channels()];
    transform.transform(&image.data, &mut data).ok()?;
    if image.layout == Layout::Cmyk {
        let mut black = [0; 3];
        transform.transform(&[255; 4], &mut black).ok()?;
        compensate_black(&mut data, black);
    }
    Some(data)
}

/// Black point compensation, which lcms (in sharp) does and moxcms does not: `black`, the darkest
/// color the inks give, becomes black, and all others move with it in linear light.
pub(super) fn compensate_black(data: &mut [u8], black: [u8; 3]) {
    let linear = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let gamma = |v: f32| {
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    let [r, g, b] = black.map(linear);
    let black = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if black >= 0.5 {
        return; // Not a sensible profile.
    }
    let mut table = [0; 256];
    for (value, entry) in (0..=u8::MAX).zip(&mut table) {
        *entry = to_byte(gamma(((linear(value) - black) / (1.0 - black)).max(0.0)) * 255.0);
    }
    for value in data {
        *value = table[usize::from(*value)];
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Clamped.
pub(super) fn to_byte(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// Terms of [`cmyk_to_rgb`]: the exponents of C, M, Y and K, and what the term adds to R, G and B.
/// The least squares fit to what sharp makes of 6561 colors; the root mean square error is 5.
#[rustfmt::skip]
const CMYK_TERMS: [([u8; 4], [f32; 3]); 34] = [
    ([0, 0, 0, 1], [-218.0, -193.0, -203.0]),
    ([0, 0, 0, 2], [50.0, -1.0, 21.0]),
    ([0, 0, 0, 3], [-71.0, -52.0, -48.0]),
    ([0, 0, 1, 0], [-6.0, -43.0, -219.0]),
    ([0, 0, 1, 1], [-4.0, 32.0, 174.0]),
    ([0, 0, 1, 2], [-2.0, -1.0, 24.0]),
    ([0, 0, 2, 0], [15.0, 24.0, -4.0]),
    ([0, 0, 2, 1], [0.0, -6.0, 25.0]),
    ([0, 0, 3, 0], [-7.0, -7.0, -33.0]),
    ([0, 1, 0, 0], [-12.0, -235.0, -148.0]),
    ([0, 1, 0, 1], [19.0, 148.0, 120.0]),
    ([0, 1, 0, 2], [-4.0, 52.0, 3.0]),
    ([0, 1, 1, 0], [-7.0, 39.0, 170.0]),
    ([0, 1, 1, 1], [10.0, -27.0, -120.0]),
    ([0, 1, 2, 0], [-2.0, -17.0, 9.0]),
    ([0, 2, 0, 0], [-19.0, 75.0, 23.0]),
    ([0, 2, 0, 1], [6.0, 20.0, -14.0]),
    ([0, 2, 1, 0], [-2.0, 6.0, -30.0]),
    ([0, 3, 0, 0], [1.0, -88.0, 0.0]),
    ([1, 0, 0, 0], [-304.0, -132.0, -44.0]),
    ([1, 0, 0, 1], [248.0, 97.0, 16.0]),
    ([1, 0, 0, 2], [30.0, 13.0, 5.0]),
    ([1, 0, 1, 0], [45.0, 27.0, 83.0]),
    ([1, 0, 1, 1], [-10.0, -11.0, -57.0]),
    ([1, 0, 2, 0], [-8.0, -6.0, 24.0]),
    ([1, 1, 0, 0], [167.0, 156.0, 25.0]),
    ([1, 1, 0, 1], [-101.0, -105.0, 4.0]),
    ([1, 1, 1, 0], [-5.0, -11.0, -53.0]),
    ([1, 2, 0, 0], [16.0, -2.0, -2.0]),
    ([2, 0, 0, 0], [-26.0, 32.0, 20.0]),
    ([2, 0, 0, 1], [-4.0, -11.0, 3.0]),
    ([2, 0, 1, 0], [-26.0, -8.0, -25.0]),
    ([2, 1, 0, 0], [-86.0, -50.0, -2.0]),
    ([3, 0, 0, 0], [39.0, -2.0, -7.0]),
];

/// CMYK without a profile. libvips takes a profile of its own for a printing process then, in which
/// inks look quite different from the ideal ones of `(1 - c) * (1 - k)`.
pub(super) fn cmyk_to_rgb(ink: [u8; 4]) -> [u8; 3] {
    let ink = ink.map(|v| f32::from(v) / 255.0);
    let powers = ink.map(|v| [1.0, v, v * v, v * v * v]);
    let mut rgb = [255.0_f32; 3];
    for (exponents, factors) in &CMYK_TERMS {
        let term: f32 = powers
            .iter()
            .zip(exponents)
            .map(|(power, &e)| power[usize::from(e)])
            .product();
        for (sum, factor) in rgb.iter_mut().zip(factors) {
            *sum += term * factor;
        }
    }
    rgb.map(to_byte)
}
