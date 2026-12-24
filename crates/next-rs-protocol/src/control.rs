//! Control messages: a 4-byte big-endian length, then JSON.

use serde::{Deserialize, Serialize};

/// Both sides must speak the same version; the worker says it in `ready`.
pub const PROTOCOL_VERSION: u32 = 1;

/// A longer message is a broken peer, not a message: the messages of this version are small.
pub const MAX_MESSAGE: u32 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum FromWorker {
    /// The worker accepts requests.
    #[serde(rename = "ready")]
    Ready { protocol: u32, pid: u32 },
    /// The app revalidated a cache tag (`revalidateTag`, `revalidatePath`).
    #[serde(rename = "cache.revalidateTag")]
    RevalidateTag { tag: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ToWorker {
    /// Finish the active requests and background work, then exit.
    #[serde(rename = "drain")]
    Drain,
}

/// The message with its length in front.
///
/// # Errors
///
/// Returns an error when the message cannot be JSON or is too long.
pub fn encode<T: Serialize>(message: &T) -> std::io::Result<Vec<u8>> {
    let body = serde_json::to_vec(message)?;
    let length = u32::try_from(body.len())
        .ok()
        .filter(|n| *n <= MAX_MESSAGE)
        .ok_or_else(|| std::io::Error::other("control message too long"))?;
    let mut out = length.to_be_bytes().to_vec();
    out.extend(body);
    Ok(out)
}

/// Reads a message from its JSON, without the length.
///
/// # Errors
///
/// Returns an error when the JSON is not a message of this version.
pub fn decode(body: &[u8]) -> serde_json::Result<FromWorker> {
    serde_json::from_slice(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_1_messages_have_a_length_prefix_and_a_type() {
        let bytes = encode(&ToWorker::Drain).expect("encodes");
        assert_eq!(bytes, b"\x00\x00\x00\x10{\"type\":\"drain\"}");
        let ready = decode(br#"{"type":"ready","protocol":1,"pid":7}"#).expect("decodes");
        assert_eq!(
            ready,
            FromWorker::Ready {
                protocol: 1,
                pid: 7
            }
        );
        assert!(decode(br#"{"type":"unknown"}"#).is_err());
    }
}
