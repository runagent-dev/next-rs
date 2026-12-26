//! What kind of image some bytes are. The name and the type that a server claims do not count.

/// The types that `detectContentType` knows, without those that are no images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Avif,
    Webp,
    Png,
    Jpeg,
    Gif,
    Svg,
    Ico,
    Icns,
    Bmp,
    Tiff,
    Jxl,
    Heic,
    Jp2,
}

const ALL: [(Format, &str, &str); 13] = [
    (Format::Avif, "image/avif", "avif"),
    (Format::Webp, "image/webp", "webp"),
    (Format::Png, "image/png", "png"),
    (Format::Jpeg, "image/jpeg", "jpeg"),
    (Format::Gif, "image/gif", "gif"),
    (Format::Svg, "image/svg+xml", "svg"),
    (Format::Ico, "image/x-icon", "ico"),
    (Format::Icns, "image/x-icns", "icns"),
    (Format::Bmp, "image/bmp", "bmp"),
    (Format::Tiff, "image/tiff", "tiff"),
    (Format::Jxl, "image/jxl", "jxl"),
    (Format::Heic, "image/heic", "heic"),
    (Format::Jp2, "image/jp2", "jp2"),
];

impl Format {
    #[must_use]
    pub fn from_mime(mime: &str) -> Option<Self> {
        ALL.iter().find(|(_, m, _)| *m == mime).map(|(f, ..)| *f)
    }

    #[must_use]
    pub fn from_extension(extension: &str) -> Option<Self> {
        ALL.iter().find(|(.., e)| *e == extension).map(|(f, ..)| *f)
    }

    #[must_use]
    pub fn mime(self) -> &'static str {
        self.names().0
    }

    /// `getExtension` (`server/serve-static.ts`)
    #[must_use]
    pub fn extension(self) -> &'static str {
        self.names().1
    }

    fn names(self) -> (&'static str, &'static str) {
        let found = ALL.iter().find(|(f, ..)| *f == self);
        found.map_or(("", ""), |(_, mime, extension)| (mime, extension))
    }

    /// `detectContentType` (`image-optimizer/detect-content-type.ts`). `None` for anything that is no
    /// image, such as a PDF.
    #[must_use]
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        let starts = |prefix: &[u8]| bytes.starts_with(prefix);
        let is_riff = starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP");
        Some(match () {
            () if starts(&[0xff, 0xd8]) => Self::Jpeg,
            () if starts(b"\x89PNG\r\n\x1a\n") => Self::Png,
            () if starts(b"GIF8") => Self::Gif,
            () if is_riff => Self::Webp,
            () if starts(b"<?xml") || starts(b"<svg") => Self::Svg,
            () if has_ftyp(bytes, *b"avif") => Self::Avif,
            () if starts(&[0, 0, 1, 0]) => Self::Ico,
            () if starts(b"icns") => Self::Icns,
            () if [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
                .iter()
                .any(|magic| starts(*magic)) =>
            {
                Self::Tiff
            }
            () if starts(b"BM") => Self::Bmp,
            () if starts(&[0xff, 0x0a]) || starts(b"\0\0\0\x0cJXL \r\n\x87\n") => Self::Jxl,
            () if has_ftyp(bytes, *b"heic") => Self::Heic,
            () if starts(b"\0\0\0\x0cjP  \r\n\x87\n") => Self::Jp2,
            () if is_other(bytes) => return None,
            () if has_svg_root(bytes) => Self::Svg,
            () => return None,
        })
    }
}

/// `hasFtypBox`
fn has_ftyp(bytes: &[u8], brand: [u8; 4]) -> bool {
    let size = u32_be(bytes, 0).unwrap_or(0) as usize;
    (16..=bytes.len()).contains(&size) && bytes[4..8] == *b"ftyp" && bytes[8..12] == brand
}

pub fn u32_be(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(four.try_into().ok()?))
}

/// The formats that the package `image-size` recognizes before SVG and that Next.js does not want. A
/// file with such a start and an `<svg>` inside is not an SVG.
fn is_other(bytes: &[u8]) -> bool {
    let is_cursor = bytes.starts_with(&[0, 0, 2, 0])
        && bytes
            .get(4..6)
            .is_some_and(|count| count.iter().any(|b| *b != 0));
    is_cursor
        || bytes.starts_with(b"%PDF-")
        || bytes.starts_with(b"DDS ")
        || bytes.starts_with(&[0xff, 0x4f, 0xff, 0x51])
        || bytes.starts_with(b"8BPS")
        || matches!(bytes, [b'P', b'1'..=b'7' | b'F', ..])
        || matches!(bytes.get(1..7), Some(b"KTX 11" | b"KTX 20"))
        || bytes.get(4..8) == Some(b"ftyp")
}

/// `/<svg\s([^>"']|"[^"]*"|'[^']*')*>/` in the first 1000 bytes.
fn has_svg_root(bytes: &[u8]) -> bool {
    let start = &bytes[..bytes.len().min(1000)];
    let text = String::from_utf8_lossy(start);
    text.match_indices("<svg").any(|(at, name)| {
        let rest = &text[at + name.len()..];
        rest.starts_with(char::is_whitespace) && closes(rest)
    })
}

/// Whether a tag ends, with `>` outside of quotes.
fn closes(mut rest: &str) -> bool {
    while let Some(at) = rest.find(['>', '"', '\'']) {
        let (found, after) = rest[at..].split_at(1);
        if found == ">" {
            return true;
        }
        match after.split_once(found) {
            Some((_, after)) => rest = after,
            None => return false,
        }
    }
    false
}

/// Whether an AVIF describes itself in the short form, a `mini` box. `sanitizeHeif` cannot clean such a file,
/// so Next.js sends the original.
#[must_use]
pub fn has_mini_box(bytes: &[u8]) -> bool {
    // `MAX_HEIF_BOXES_SCANNED`
    const MOST: usize = 8192;
    let mut at = 0;
    for _ in 0..MOST {
        let (Some(size), Some(kind)) = (u32_be(bytes, at), bytes.get(at + 4..at + 8)) else {
            return false;
        };
        if kind == b"mini" {
            return true;
        }
        let size = match size {
            0 => return false,
            1 => bytes.get(at + 8..at + 16).map_or(0, |long| {
                let long = long.iter().fold(0, |size, b| size << 8 | u64::from(*b));
                usize::try_from(long).unwrap_or(usize::MAX)
            }),
            size => size as usize,
        };
        // Less than its own header: the file is broken.
        if size < 8 {
            return false;
        }
        at = at.saturating_add(size);
    }
    true
}

/// The package `is-animated`: whether a GIF, PNG or WebP has more than one picture.
#[must_use]
pub fn is_animated(bytes: &[u8]) -> bool {
    match Format::detect(bytes) {
        Some(Format::Gif) => is_animated_gif(bytes),
        Some(Format::Png) => is_animated_png(bytes),
        Some(Format::Webp) => bytes.len() >= 30 && bytes[12..16] == *b"VP8X" && bytes[20] & 2 != 0,
        _ => false,
    }
}

fn is_animated_gif(bytes: &[u8]) -> bool {
    let byte = |at: usize| bytes.get(at).copied().unwrap_or(0);
    let table = |flags: u8| {
        if flags & 0x80 == 0 {
            0
        } else {
            3 << ((flags & 7) + 1)
        }
    };
    // The end of a list of blocks, each with its length in front.
    let skip = |mut at: usize| {
        while byte(at) != 0 {
            at += usize::from(byte(at)) + 1;
        }
        at + 1
    };
    let mut at = 13 + table(byte(10));
    let mut pictures = 0;
    while pictures < 2 && at < bytes.len() {
        match byte(at) {
            0x2c => {
                pictures += 1;
                at = skip(at + 10 + table(byte(at + 9)) + 1);
            }
            0x21 => at = skip(at + 2),
            _ => break,
        }
    }
    pictures > 1
}

fn is_animated_png(bytes: &[u8]) -> bool {
    let mut has_control = false;
    let mut has_picture = false;
    let mut previous: &[u8] = b"";
    let mut at = 8;
    while let (Some(length), Some(kind)) = (u32_be(bytes, at), bytes.get(at + 4..at + 8)) {
        match kind {
            b"acTL" => has_control = true,
            b"IDAT" if !has_control || !matches!(previous, b"fcTL" | b"IDAT") => return false,
            b"IDAT" => has_picture = true,
            b"fdAT" => return has_picture && matches!(previous, b"fcTL" | b"fdAT"),
            _ => {}
        }
        previous = kind;
        at += length as usize + 12;
    }
    false
}
