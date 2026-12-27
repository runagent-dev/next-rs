//! Control messages: a 4-byte big-endian length, then JSON.

use serde::{Deserialize, Serialize};

/// Both sides must speak the same version; the worker says it in `ready`.
pub const PROTOCOL_VERSION: u32 = 5;

/// The oldest version of a worker that still works: a build has its own copy of the worker. Version 4 has no
/// `waitUntil` messages. Such an app can fall asleep during that work, and then has the drain timeout for it.
pub const OLDEST_VERSION: u32 = 4;

/// The exit code of a worker that ends because of `drain`. With any other the app ended it.
pub const DRAINED: i32 = 94;

/// A longer message is a broken peer, not a message. An app chooses the length of its cache tags.
pub const MAX_MESSAGE: u32 = 16 * 1024 * 1024;

/// A cache tag that the app revalidated, as Next.js keeps it (`TagManifestEntry` in
/// `server/lib/incremental-cache/tags-manifest.external.ts`). The times are milliseconds since 1970.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum FromWorker {
    /// The worker runs and waits for `tags` and `start`.
    #[serde(rename = "hello")]
    Hello { protocol: u32, pid: u32 },
    /// The worker accepts requests.
    #[serde(rename = "ready")]
    Ready,
    /// The app revalidated a cache tag (`revalidateTag`, `revalidatePath`).
    #[serde(rename = "cache.revalidateTag")]
    RevalidateTag(Tag),
    /// The worker has the tags up to the one with this number (`Tags`).
    #[serde(rename = "tags.heard")]
    TagsHeard { number: u64 },
    /// The app has no handler of its own for the signal, so nothing in it will end the worker.
    #[serde(rename = "signal.unhandled")]
    SignalUnhandled,
    /// The app has `waitUntil` work, so it is not idle, also without a request.
    #[serde(rename = "waitUntil.start")]
    WaitUntilStart,
    /// All of that work is done.
    #[serde(rename = "waitUntil.end")]
    WaitUntilEnd,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ToWorker {
    /// What other workers of this server revalidated: this one must not serve it.
    #[serde(rename = "tags")]
    Tags {
        tags: Vec<Tag>,
        /// The worker says when it has them, if there is one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u64>,
    },
    /// Accept requests.
    #[serde(rename = "start")]
    Start,
    /// The server got this signal and will stop: run the app's own handlers for it.
    #[serde(rename = "signal")]
    Signal { signal: String },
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
        let hello = decode(br#"{"type":"hello","protocol":5,"pid":7}"#).expect("decodes");
        assert_eq!(
            hello,
            FromWorker::Hello {
                protocol: 5,
                pid: 7
            }
        );
        let tag = decode(br#"{"type":"cache.revalidateTag","tag":"a","expired":1.5}"#);
        let expected = Tag {
            tag: "a".to_owned(),
            stale: None,
            expired: Some(1.5),
        };
        assert_eq!(tag.expect("decodes"), FromWorker::RevalidateTag(expected));
        assert!(decode(br#"{"type":"unknown"}"#).is_err());
    }
}
