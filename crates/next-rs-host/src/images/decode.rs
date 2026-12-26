//! Undoes `content-encoding` (`decompressBody` of `server/image-optimizer.ts`).
//!
//! A few bytes can stand for gigabytes, also between two encodings where nobody sees them. So each step has a
//! limit and looks at the clock, and all of it runs on a thread that may block.

use std::io::{self, BufRead as _, BufReader, Read};
use std::time::Instant;

use brotli_decompressor::Decompressor;
use bytes::{Buf as _, Bytes};
use flate2::bufread::{DeflateDecoder, GzDecoder, ZlibDecoder};
use http::{HeaderMap, header};

/// `MAX_CONTENT_ENCODINGS`
const MOST: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    Gzip,
    Deflate,
    Brotli,
}

/// How a body is encoded, the last step first. With a name that Next.js does not know, nothing is
/// decoded. `None` when there are too many.
pub fn codings(headers: &HeaderMap) -> Option<Vec<Coding>> {
    let mut names = vec![];
    for value in headers.get_all(header::CONTENT_ENCODING) {
        let value = String::from_utf8_lossy(value.as_bytes()).to_lowercase();
        names.extend(value.split(',').map(|name| name.trim().to_owned()));
    }
    if names.len() > MOST {
        return None;
    }
    let known = names.iter().rev().map(|name| match name.as_str() {
        "gzip" | "x-gzip" => Some(Coding::Gzip),
        "deflate" => Some(Coding::Deflate),
        "br" => Some(Coding::Brotli),
        _ => None,
    });
    Some(known.collect::<Option<_>>().unwrap_or_default())
}

#[derive(Debug)]
pub enum BadBody {
    TooLarge,
    Broken(io::Error),
}

impl From<io::Error> for BadBody {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::FileTooLarge => Self::TooLarge,
            _ => Self::Broken(e),
        }
    }
}

/// Gives the decoded body, with at most `most` bytes.
pub fn decode(
    body: Bytes,
    codings: &[Coding],
    most: u64,
    until: Instant,
) -> Result<Bytes, BadBody> {
    if codings.is_empty() {
        return Ok(body);
    }
    // What is between two steps is a compressed image, so it is hardly larger than the image.
    let between = most.saturating_mul(2);
    let mut reader: Box<dyn Read> = Box::new(body.reader());
    for coding in codings {
        let inner = BufReader::with_capacity(CHUNK, reader);
        reader = Box::new(Step {
            inner: open(*coding, inner)?,
            left: between,
            until,
        });
    }
    let mut out = vec![];
    let mut chunk = vec![0; CHUNK];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            return Ok(out.into());
        }
        out.extend_from_slice(&chunk[..n]);
        if out.len() as u64 > most {
            return Err(BadBody::TooLarge);
        }
    }
}

const CHUNK: usize = 16 * 1024;
type Input = BufReader<Box<dyn Read>>;

fn open(coding: Coding, mut input: Input) -> io::Result<Box<dyn Read>> {
    let first = first(&mut input)?;
    Ok(match (coding, first) {
        (_, None) => Box::new(io::empty()),
        (Coding::Gzip, _) => Box::new(Gzip(Some(GzDecoder::new(input)))),
        // Some servers send the raw form.
        (Coding::Deflate, Some(byte)) if byte & 0x0f == 8 => Box::new(ZlibDecoder::new(input)),
        (Coding::Deflate, _) => Box::new(DeflateDecoder::new(input)),
        // A window of up to 1 GiB, which is no part of the format of the web (RFC 7932, section 9.1).
        (Coding::Brotli, Some(byte)) if byte & 0x7f == 0x11 => {
            return Err(io::Error::other("the brotli window is too large"));
        }
        (Coding::Brotli, _) => Box::new(Decompressor::new(input, CHUNK)),
    })
}

/// The next byte, without taking it.
fn first(input: &mut Input) -> io::Result<Option<u8>> {
    Ok(input.fill_buf()?.first().copied())
}

/// One step of the decoding, with its limits.
struct Step {
    inner: Box<dyn Read>,
    left: u64,
    until: Instant,
}

impl Read for Step {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if Instant::now() > self.until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let n = match self.inner.read(out) {
            // As in Next.js a body may end too early: the image shows what is there.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => 0,
            n => n?,
        };
        self.left = self
            .left
            .checked_sub(n as u64)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(n)
    }
}

/// Gzip with one or more members. As in Node, zeros after a member are padding, and end the body.
struct Gzip(Option<GzDecoder<Input>>);

impl Read for Gzip {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while let Some(member) = &mut self.0 {
            let n = member.read(out)?;
            if n > 0 || out.is_empty() {
                return Ok(n);
            }
            let Some(member) = self.0.take() else { break };
            let mut input = member.into_inner();
            match first(&mut input)? {
                None | Some(0) => {}
                Some(0x1f) => self.0 = Some(GzDecoder::new(input)),
                Some(_) => return Err(io::Error::other("no gzip after gzip")),
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::time::Duration;

    use flate2::Compression;
    use flate2::write::{GzEncoder, ZlibEncoder};

    use super::Coding::{Brotli, Deflate, Gzip};
    use super::*;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(vec![], Compression::fast());
        encoder.write_all(data).expect("writes");
        encoder.finish().expect("ends")
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(vec![], Compression::fast());
        encoder.write_all(data).expect("writes");
        encoder.finish().expect("ends")
    }

    /// Brotli without compression (RFC 7932, section 9.2): a window of 16 bits, one block and the end.
    fn brotli(data: &[u8]) -> Vec<u8> {
        let length = u32::try_from(data.len() - 1).expect("small");
        assert!(length < 1 << 16);
        // Window 0, not the last block, 4 nibbles of length, not compressed.
        let head = length << 4 | 1 << 20;
        let mut out = head.to_le_bytes()[..3].to_vec();
        out.extend(data);
        out.push(3);
        out
    }

    fn run(body: Vec<u8>, codings: &[Coding]) -> Result<Bytes, BadBody> {
        let until = Instant::now() + Duration::from_secs(5);
        decode(body.into(), codings, 1000, until)
    }

    #[test]
    fn sec_7_encodings_are_undone_in_order() {
        let text = b"some text";
        for (body, codings) in [
            (gzip(text), &[Gzip][..]),
            (brotli(text), &[Brotli]),
            (brotli(&gzip(text)), &[Brotli, Gzip]),
            (gzip(&zlib(text)), &[Gzip, Deflate]),
        ] {
            assert_eq!(run(body, codings).expect("decodes"), &text[..]);
        }
        let two = [gzip(b"some "), gzip(b"text"), vec![0; 9]].concat();
        assert_eq!(run(two, &[Gzip]).expect("decodes"), &text[..]);
    }

    #[test]
    fn sec_7_what_comes_after_the_end_cannot_stop_the_server() {
        let text = b"some text";
        let more = [zlib(text), b"more".to_vec()].concat();
        assert_eq!(
            run(brotli(&more), &[Brotli, Deflate]).expect("ends"),
            &text[..]
        );
        let more = [brotli(text), b"more".to_vec()].concat();
        assert_eq!(
            run(brotli(&more), &[Brotli, Brotli]).expect("ends"),
            &text[..]
        );
        assert!(run([gzip(text), b"more".to_vec()].concat(), &[Gzip]).is_err());
    }

    #[test]
    fn sec_7_a_few_bytes_cannot_become_many() {
        let large = gzip(&vec![0; 100_000]);
        assert!(matches!(run(large, &[Gzip]), Err(BadBody::TooLarge)));
        // Empty blocks: nothing comes out at the end, however much is between.
        let empty = [0, 0, 0, 0xff, 0xff].repeat(1_000_000);
        let twice = gzip(&gzip(&empty));
        assert!(twice.len() < 5000, "{}", twice.len());
        let result = run(twice, &[Gzip, Gzip, Deflate]);
        assert!(matches!(result, Err(BadBody::TooLarge)));
        // `BROTLI_PARAM_LARGE_WINDOW`
        assert!(matches!(
            run(vec![0x11, 30, 0], &[Brotli]),
            Err(BadBody::Broken(_))
        ));
        let late = decode(gzip(b"x").into(), &[Gzip], 10, Instant::now());
        assert!(matches!(late, Err(BadBody::Broken(_))));
    }
}
