//! Decoded pixels, and making them fewer: `vips_resize` of libvips.
//!
//! PNG rows, and any image that shrinks by 4 or more, go through a box filter first (libvips does the same
//! with its `gap` of 2), so that only the reduced image has to be in memory next to what the decoder needs.

use fast_image_resize as fir;

use super::size::{Target, round};
use super::{Error, decode_error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layout {
    Gray,
    GrayAlpha,
    Rgb,
    Rgba,
    Cmyk,
}

impl Layout {
    pub(super) const fn channels(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba | Self::Cmyk => 4,
        }
    }

    pub(super) const fn has_alpha(self) -> bool {
        matches!(self, Self::GrayAlpha | Self::Rgba)
    }
}

/// 8-bit interleaved pixels, alpha not multiplied in.
pub(super) struct Image {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) layout: Layout,
    pub(super) data: Vec<u8>,
}

/// The output of [`Reducer`]: an image, and how many source pixels one of its pixels stands for.
pub(super) struct Reduced {
    pub(super) image: Image,
    pub(super) source: (u32, u32),
    pub(super) factor: u32,
    pub(super) target: Target,
}

/// Averages blocks of `factor` x `factor` pixels while the rows come in.
pub(super) struct Reducer {
    target: Target,
    layout: Layout,
    source: (u32, u32),
    factor: u32,
    width: u32,
    sums: Vec<u32>,
    rows_in_sums: u32,
    rows: u32,
    opaque: bool,
    data: Vec<u8>,
}

impl Reducer {
    pub(super) fn new(
        width: u32,
        height: u32,
        layout: Layout,
        target: Target,
    ) -> Result<Self, Error> {
        // What is left for the Lanczos filter is a shrink of 2 or more, as in libvips. 256 keeps
        // the alpha-weighted sums of a block below 2^32.
        let factor = round((target.shrink_x.min(target.shrink_y) / 2.0).floor()).clamp(1, 256);
        let out_width = width.div_ceil(factor);
        let size = out_width as usize * height.div_ceil(factor) as usize * layout.channels();
        let mut data = Vec::new();
        data.try_reserve_exact(size).map_err(decode_error)?;
        let sums = if factor == 1 {
            0
        } else {
            out_width as usize * layout.channels()
        };
        Ok(Self {
            target,
            layout,
            source: (width, height),
            factor,
            width: out_width,
            sums: vec![0; sums],
            rows_in_sums: 0,
            rows: 0,
            opaque: true,
            data,
        })
    }

    /// Takes the next row. Rows after the last one are ignored.
    pub(super) fn push(&mut self, row: &[u8]) {
        if self.rows == self.source.1 {
            return;
        }
        self.rows += 1;
        let channels = self.layout.channels();
        let row = &row[..row.len().min(self.source.0 as usize * channels)];
        if self.layout.has_alpha() && self.opaque {
            self.opaque = row
                .iter()
                .skip(channels - 1)
                .step_by(channels)
                .all(|&a| a == 255);
        }
        if self.factor == 1 {
            self.data.extend_from_slice(row);
            return;
        }
        let blocks = row
            .chunks(self.factor as usize * channels)
            .zip(self.sums.chunks_exact_mut(channels));
        match self.layout {
            Layout::Gray => sum_blocks::<1>(blocks),
            Layout::GrayAlpha => sum_alpha_blocks::<2>(blocks),
            Layout::Rgb => sum_blocks::<3>(blocks),
            Layout::Rgba => sum_alpha_blocks::<4>(blocks),
            Layout::Cmyk => sum_blocks::<4>(blocks),
        }
        self.rows_in_sums += 1;
        if self.rows_in_sums == self.factor {
            self.flush();
        }
    }

    pub(super) fn flush(&mut self) {
        if self.rows_in_sums == 0 {
            return;
        }
        let channels = self.layout.channels();
        let last = self.width as usize - 1;
        let last_columns = self.source.0 - (self.width - 1) * self.factor;
        for (x, sums) in self.sums.chunks_exact(channels).enumerate() {
            let count = self.rows_in_sums * if x == last { last_columns } else { self.factor };
            if self.layout.has_alpha() {
                let alpha = sums[channels - 1];
                self.data
                    .extend(sums[..channels - 1].iter().map(|&sum| average(sum, alpha)));
                self.data.push(average(alpha, count));
            } else {
                self.data
                    .extend(sums.iter().map(|&sum| average(sum, count)));
            }
        }
        self.sums.fill(0);
        self.rows_in_sums = 0;
    }

    pub(super) fn finish(mut self) -> Result<Reduced, Error> {
        if self.rows != self.source.1 {
            return Err("decode: missing rows".to_owned());
        }
        self.flush();
        let height = self.source.1.div_ceil(self.factor);
        let size = self.width as usize * height as usize * self.layout.channels();
        if self.data.len() != size {
            return Err("decode: rows of the wrong length".to_owned());
        }
        let mut image = Image {
            width: self.width,
            height,
            layout: self.layout,
            data: self.data,
        };
        if self.opaque {
            drop_alpha(&mut image);
        }
        Ok(Reduced {
            image,
            source: self.source,
            factor: self.factor,
            target: self.target,
        })
    }
}

pub(super) fn sum_blocks<'a, const N: usize>(
    blocks: impl Iterator<Item = (&'a [u8], &'a mut [u32])>,
) {
    for (block, sums) in blocks {
        for pixel in block.as_chunks::<N>().0 {
            for (sum, &value) in sums.iter_mut().zip(pixel) {
                *sum += u32::from(value);
            }
        }
    }
}

/// Like [`sum_blocks`], with every color weighted by its alpha, which is the last channel.
pub(super) fn sum_alpha_blocks<'a, const N: usize>(
    blocks: impl Iterator<Item = (&'a [u8], &'a mut [u32])>,
) {
    for (block, sums) in blocks {
        for pixel in block.as_chunks::<N>().0 {
            let alpha = u32::from(pixel[N - 1]);
            for (sum, &value) in sums.iter_mut().zip(&pixel[..N - 1]) {
                *sum += u32::from(value) * alpha;
            }
            sums[N - 1] += alpha;
        }
    }
}

/// `sum / count`, rounded. 0 when `count` is.
pub(super) fn average(sum: u32, count: u32) -> u8 {
    let rounded = (u64::from(sum) + u64::from(count / 2)).checked_div(u64::from(count));
    u8::try_from(rounded.unwrap_or(0)).unwrap_or(u8::MAX)
}

pub(super) fn drop_alpha(image: &mut Image) {
    let (channels, layout) = match image.layout {
        Layout::GrayAlpha => (2, Layout::Gray),
        Layout::Rgba => (4, Layout::Rgb),
        _ => return,
    };
    let pixels = image.data.len() / channels;
    for i in 0..pixels {
        image
            .data
            .copy_within(i * channels..(i + 1) * channels - 1, i * (channels - 1));
    }
    image.data.truncate(pixels * (channels - 1));
    image.layout = layout;
}

/// Reduces decoded pixels whose rows start every `stride` bytes.
pub(super) fn reduce(
    pixels: &[u8],
    stride: usize,
    (width, height): (u32, u32),
    layout: Layout,
    target: Target,
) -> Result<Reduced, Error> {
    let mut reducer = Reducer::new(width, height, layout, target)?;
    for row in pixels.chunks_exact(stride.max(1)) {
        reducer.push(row);
    }
    reducer.finish()
}

pub(super) fn add_alpha(rgb: &[u8]) -> Vec<u8> {
    rgb.as_chunks()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, 255])
        .collect()
}

/// The part of a side that the result shows, in reduced pixels: start and length. The length of the
/// result is a whole number, so that it can show a little more or less than there is; libvips
/// (`vips_reducev_build`) keeps the scale exact and shares the difference between both ends.
pub(super) fn window(source: u32, result: u32, shrink: f64, factor: u32) -> (f64, f64) {
    let shown = f64::from(result) * shrink;
    let factor = f64::from(factor);
    ((f64::from(source) - shown) / 2.0 / factor, shown / factor)
}

/// Repeats the pixels at the edges: `x` columns left and right, `y` rows above and below.
pub(super) fn pad(image: Image, (x, y): (u32, u32)) -> Image {
    if (x, y) == (0, 0) {
        return image;
    }
    let channels = image.layout.channels();
    let (width, height) = (image.width + 2 * x, image.height + 2 * y);
    let mut data = Vec::with_capacity(width as usize * height as usize * channels);
    let rows = image.data.chunks_exact(image.width as usize * channels);
    let above = rows.clone().take(1).cycle().take(y as usize);
    let below = rows
        .clone()
        .next_back()
        .into_iter()
        .cycle()
        .take(y as usize);
    for row in above.chain(rows).chain(below) {
        for _ in 0..x {
            data.extend_from_slice(&row[..channels]);
        }
        data.extend_from_slice(row);
        for _ in 0..x {
            data.extend_from_slice(&row[row.len() - channels..]);
        }
    }
    Image {
        width,
        height,
        layout: image.layout,
        data,
    }
}

pub(super) fn resize(reduced: Reduced) -> Result<Image, Error> {
    let Reduced {
        image,
        source,
        factor,
        target,
    } = reduced;
    if (image.width, image.height) == (target.width, target.height) {
        return Ok(image);
    }
    let (left, width) = window(source.0, target.width, target.shrink_x, factor);
    let (top, height) = window(source.1, target.height, target.shrink_y, factor);
    let padding = (
        round((-left).max(0.0).ceil()),
        round((-top).max(0.0).ceil()),
    );
    let image = pad(image, padding);
    let (left, top) = (left + f64::from(padding.0), top + f64::from(padding.1));
    let resize_options = fir::ResizeOptions::new()
        .crop(left, top, width, height)
        .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Lanczos3));
    let Image {
        width,
        height,
        layout,
        data,
    } = image;
    let wide = layout.has_alpha();
    let pixel_type = match layout {
        Layout::Gray => fir::PixelType::U8,
        // 16 bits, for the colors of nearly transparent pixels.
        Layout::GrayAlpha => fir::PixelType::U16x2,
        Layout::Rgb => fir::PixelType::U8x3,
        Layout::Rgba => fir::PixelType::U16x4,
        Layout::Cmyk => fir::PixelType::U8x4,
    };
    let error = |error: &dyn std::fmt::Display| format!("resize: {error}");
    let source = if wide {
        let mut source = fir::images::Image::new(width, height, pixel_type);
        for (to, &from) in source
            .buffer_mut()
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(&data)
        {
            to.fill(from); // times 257
        }
        drop(data);
        source
    } else {
        fir::images::Image::from_vec_u8(width, height, data, pixel_type).map_err(|e| error(&e))?
    };
    let mut result = fir::images::Image::new(target.width, target.height, pixel_type);
    let resize_options = resize_options.use_alpha(wide);
    fir::Resizer::new()
        .resize(&source, &mut result, &resize_options)
        .map_err(|e| error(&e))?;
    drop(source);
    let data = if wide {
        let samples = result.buffer().as_chunks::<2>().0.iter();
        samples
            .map(|&s| average(u32::from(u16::from_ne_bytes(s)), 257))
            .collect()
    } else {
        result.into_vec()
    };
    Ok(Image {
        width: target.width,
        height: target.height,
        layout,
        data,
    })
}

/// Applies an EXIF orientation, 1 to 8.
pub(super) fn orient(image: Image, orientation: u8) -> Image {
    if !(2..=8).contains(&orientation) {
        return image;
    }
    let channels = image.layout.channels();
    let (width, height) = (image.width as usize, image.height as usize);
    let (out_width, out_height) = if orientation >= 5 {
        (height, width)
    } else {
        (width, height)
    };
    let mut data = Vec::with_capacity(image.data.len());
    for y in 0..out_height {
        for x in 0..out_width {
            let (from_x, from_y) = match orientation {
                2 => (width - 1 - x, y),
                3 => (width - 1 - x, height - 1 - y),
                4 => (x, height - 1 - y),
                5 => (y, x),
                6 => (y, height - 1 - x),
                7 => (width - 1 - y, height - 1 - x),
                _ => (width - 1 - y, x),
            };
            let at = (from_y * width + from_x) * channels;
            data.extend_from_slice(&image.data[at..at + channels]);
        }
    }
    let (width, height) = if orientation >= 5 {
        (image.height, image.width)
    } else {
        (image.width, image.height)
    };
    Image {
        width,
        height,
        layout: image.layout,
        data,
    }
}
