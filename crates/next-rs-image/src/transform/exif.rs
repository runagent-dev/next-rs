//! The orientation in the EXIF data of an image.

/// The orientation in an EXIF block, or 1: `readOrientation` of Next.js
/// (`dist/server/image-optimizer/sanitize-exif.js`), which never follows a pointer to another IFD.
pub(super) fn orientation(exif: &[u8]) -> u8 {
    read_orientation(exif.strip_prefix(b"Exif\0\0").unwrap_or(exif)).unwrap_or(1)
}

pub(super) fn read_orientation(tiff: &[u8]) -> Option<u8> {
    const ORIENTATION: u32 = 0x0112;
    const ENTRY: usize = 12;
    let little_endian = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read = |offset: usize, size: usize| -> Option<u32> {
        let bytes = tiff.get(offset..offset.checked_add(size)?)?;
        let push = |value: u32, &byte: &u8| value << 8 | u32::from(byte);
        Some(if little_endian {
            bytes.iter().rev().fold(0, push)
        } else {
            bytes.iter().fold(0, push)
        })
    };
    if read(2, 2)? != 0x2a {
        return None;
    }
    let ifd = usize::try_from(read(4, 4)?).ok()?;
    let count = usize::try_from(read(ifd, 2)?).ok()?.min(8192);
    let entry = (0..count)
        .map(|i| ifd + 2 + i * ENTRY)
        .take_while(|entry| entry + ENTRY <= tiff.len())
        .find(|&entry| read(entry, 2) == Some(ORIENTATION))?;
    let size = match read(entry + 2, 2)? {
        1 | 6 => 1,
        3 | 8 => 2,
        4 | 9 => 4,
        _ => return None,
    };
    let length = usize::try_from(read(entry + 4, 4)?)
        .ok()?
        .checked_mul(size)?;
    let offset = match length {
        0 => return None,
        1..=4 => entry + 8,
        _ => usize::try_from(read(entry + 8, 4)?).ok()?,
    };
    if offset.checked_add(length)? > tiff.len() {
        return None;
    }
    u8::try_from(read(offset, size)?)
        .ok()
        .filter(|value| (1..=8).contains(value))
}
