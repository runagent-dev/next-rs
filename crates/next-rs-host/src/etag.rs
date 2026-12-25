//! `generateETag` (`server/lib/etag.ts`).

/// The `ETag` of a text, as the build of the adapter makes it.
pub fn generate(content: &[u8]) -> String {
    // The hash is over the UTF-16 units of the text, and so is the length.
    let units: Vec<u16> = String::from_utf8_lossy(content).encode_utf16().collect();
    let hash = base36(fnv1a52(&units));
    format!("\"{hash}{}\"", base36(units.len() as u64))
}

/// FNV-1a with 64 bits, folded to the 52 that a JavaScript number holds. The original works on four
/// parts of 16 bits and multiplies by the same prime.
fn fnv1a52(units: &[u16]) -> u64 {
    const PRIME: u64 = 0x0100_0000_01b3;
    let hash = units.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, unit| {
        (hash ^ u64::from(*unit)).wrapping_mul(PRIME)
    });
    let high = hash >> 48;
    ((high & 15) << 48) | (hash & 0xffff_ffff_0000) | ((hash & 0xffff) ^ (high >> 4))
}

fn base36(mut number: u64) -> String {
    let mut digits = vec![];
    loop {
        let digit = u32::try_from(number % 36).ok();
        digits.push(digit.and_then(|d| char::from_digit(d, 36)).unwrap_or('0'));
        number /= 36;
        if number == 0 {
            return digits.iter().rev().collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values are from `generateETag` of the pinned Next.js.
    #[test]
    fn cac_1_the_etag_is_that_of_next_js() {
        for (text, expected) in [
            ("", r#""78p3gz236i0""#),
            ("a", r#""ap6mcnqid61""#),
            ("<p>café 😀</p>", r#""3i76eji1v0e""#),
            (&"x".repeat(5000), r#""gkbk50ouxd3uw""#),
        ] {
            assert_eq!(generate(text.as_bytes()), expected, "{text}");
        }
    }
}
