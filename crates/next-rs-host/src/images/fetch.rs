//! Images of other servers: `fetchExternalImage` (`server/image-optimizer.ts`).

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderValue, Request, Response, StatusCode, header};
use http_body_util::Empty;
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use next_rs_protocol::ImageSettings;
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, lookup_host};
use tokio::sync::Semaphore;
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::{Instant, sleep, timeout_at};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use url::{Host, Url};

use super::address::is_private;
use super::decode::{BadBody, codings, decode};
use super::{Failure, Source, Unread, collect, complain, is_redirect, shown};

/// `agentOptions.timeout`: for one answer, from the first packet to the last.
const TIMEOUT: Duration = Duration::from_secs(7);
const BAD_ANSWER: &str = "\"url\" parameter is valid but upstream response is invalid";

/// Gets `href`, also after redirects. Each address is checked, and then the connection goes to exactly
/// that address: a name cannot lead somewhere else the second time (SEC-7).
pub async fn fetch(
    href: &str,
    settings: &ImageSettings,
    redirects: u32,
    memory: &Arc<Semaphore>,
) -> Result<Source, Failure> {
    let mut url = Url::parse(href)?;
    let mut left = redirects;
    loop {
        let late = || {
            complain(format_args!("the image {} took too long", shown(&url)));
            Failure::told(
                StatusCode::GATEWAY_TIMEOUT,
                "\"url\" parameter is valid but upstream response timed out",
            )
        };
        let deadline = Instant::now() + TIMEOUT;
        let answer = timeout_at(deadline, ask(&url, settings.allow_local_ip)).await;
        let response = answer.map_err(|_| late())??;
        let status = response.status();
        let Some(to) = location(&url, &response) else {
            let refused = |status, why: &str| {
                complain(format_args!("the image {} {why}", shown(&url)));
                Err(Failure::told(status, BAD_ANSWER))
            };
            if !status.is_success() {
                return refused(status, &format!("has the status {status}"));
            }
            let Some(codings) = codings(response.headers()) else {
                return refused(StatusCode::BAD_REQUEST, "is encoded too often");
            };
            let most = settings.maximum_response_body;
            let (parts, body) = response.into_parts();
            // The limit is for the image. Its encoded form can be a little larger.
            let encoded = match codings[..] {
                [] => most,
                _ => most.saturating_add(most / 8 + 64 * 1024),
            };
            let (body, permit, deadline) = match collect(body, encoded, memory, deadline).await {
                Ok(collected) => collected,
                Err(Unread::TooLarge) => {
                    return refused(StatusCode::PAYLOAD_TOO_LARGE, "is too large");
                }
                Err(Unread::Late) => return Err(late()),
                Err(Unread::Broken(e)) => return Err(e.into()),
            };
            // A few bytes can become a large image.
            let start = Instant::now();
            let permit = match permit {
                None if !codings.is_empty() => Arc::clone(memory).acquire_owned().await.ok(),
                permit => permit,
            };
            let deadline = deadline + start.elapsed();
            let until = deadline.into_std();
            let decoding = spawn_blocking(move || {
                // The right stays with the memory, also when nobody waits for this any more.
                decode(body, &codings, most, until).map(|body| (body, permit))
            });
            let (body, permit) =
                match timeout_at(deadline, decoding).await.map_err(|_| late())?? {
                    Ok(done) => done,
                    Err(BadBody::TooLarge) => {
                        return refused(StatusCode::PAYLOAD_TOO_LARGE, "is too large");
                    }
                    Err(BadBody::Broken(e)) if e.kind() == io::ErrorKind::TimedOut => {
                        return Err(late());
                    }
                    Err(BadBody::Broken(e)) => return Err(e.into()),
                };
            if body.is_empty() {
                return refused(StatusCode::BAD_REQUEST, "is empty");
            }
            return Ok(Source::new(&parts.headers, body, permit));
        };
        if !matches!(to.scheme(), "http" | "https") {
            let (from, to) = (shown(&url), shown(&to));
            let why = format!("the image {from} leads to {to}, which is not on the web");
            return Err(Failure::Broken(why));
        }
        if left == 0 {
            complain(format_args!(
                "the image {} has too many redirects",
                shown(&url)
            ));
            return Err(Failure::told(StatusCode::LOOP_DETECTED, BAD_ANSWER));
        }
        left -= 1;
        url = to;
    }
}

/// Where an answer sends us.
fn location(url: &Url, response: &Response<Incoming>) -> Option<Url> {
    let location = response.headers().get(header::LOCATION)?;
    if location.is_empty() {
        return None;
    }
    let to = url.join(&String::from_utf8_lossy(location.as_bytes())).ok();
    to.filter(|_| is_redirect(response.status()))
}

/// Gives the answer without its body.
async fn ask(url: &Url, allow_local_ip: bool) -> Result<Response<Incoming>, Failure> {
    let addresses = addresses(url, allow_local_ip).await?;
    let stream = connect(&addresses).await?;
    let _ = stream.set_nodelay(true);
    if url.scheme() != "https" {
        return send(stream, url).await;
    }
    let name = match url.host() {
        Some(Host::Ipv4(ip)) => ServerName::from(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => ServerName::from(IpAddr::V6(ip)),
        _ => ServerName::try_from(url.host_str().unwrap_or_default().to_owned())?,
    };
    let connector = TlsConnector::from(Arc::clone(&TLS));
    send(connector.connect(name, stream).await?, url).await
}

/// Where `url` is, when an image may come from there.
async fn addresses(url: &Url, allow_local_ip: bool) -> Result<Vec<SocketAddr>, Failure> {
    let port = url.port_or_known_default().unwrap_or(80);
    let addresses: Vec<SocketAddr> = match url.host() {
        None => vec![],
        Some(Host::Ipv4(ip)) => vec![(ip, port).into()],
        Some(Host::Ipv6(ip)) => vec![(ip, port).into()],
        Some(Host::Domain(name)) => lookup_host((name, port)).await?.collect(),
    };
    let private: Vec<IpAddr> = addresses
        .iter()
        .map(SocketAddr::ip)
        .filter(|ip| is_private(*ip))
        .collect();
    if !allow_local_ip && !private.is_empty() {
        complain(format_args!(
            "the image {} is at the private address {private:?}. If you expect this and know the risk, set images.dangerouslyAllowLocalIP",
            shown(url)
        ));
        return Err(Failure::told(
            StatusCode::BAD_REQUEST,
            "\"url\" parameter is not allowed",
        ));
    }
    Ok(addresses)
}

/// Connects to the first address that answers, as `autoSelectFamily` of Node: IPv6 and IPv4 take turns, and
/// each next one starts a bit later. An address that does not answer costs little.
async fn connect(addresses: &[SocketAddr]) -> io::Result<TcpStream> {
    /// `autoSelectFamilyAttemptTimeout`
    const NEXT: Duration = Duration::from_millis(250);
    let is_first = |a: &&SocketAddr| a.is_ipv6() == addresses[0].is_ipv6();
    let (first, second): (Vec<_>, Vec<_>) = addresses.iter().partition(is_first);
    let mut second = second.into_iter();
    let turns = first.into_iter().flat_map(|a| [Some(a), second.next()]);
    let mut turns: VecDeque<SocketAddr> = turns.flatten().copied().collect();
    turns.extend(second);
    let mut last = io::Error::other("the host has no address");
    // Those that lose end with the set.
    let mut running = JoinSet::new();
    loop {
        if let Some(address) = turns.pop_front() {
            running.spawn(TcpStream::connect(address));
        }
        let next = async {
            if turns.is_empty() {
                std::future::pending::<()>().await;
            }
            sleep(NEXT).await;
        };
        tokio::select! {
            connected = running.join_next() => match connected {
                Some(Ok(Ok(stream))) => return Ok(stream),
                Some(Ok(Err(e))) => last = e,
                Some(Err(e)) => last = e.into(),
                None => return Err(last),
            },
            () = next => {}
        }
    }
}

/// Sends the request, with the headers of `BASE_REQ_HEADERS` and nothing of the client.
async fn send(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    url: &Url,
) -> Result<Response<Incoming>, Failure> {
    let (mut sender, connection) = http1::Builder::new()
        // `maxHeadersCount` of Node.
        .max_headers(2000)
        .handshake(TokioIo::new(stream))
        .await?;
    // Ends when the sender and the body are gone.
    tokio::spawn(connection);
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
    let encodings = if url.scheme() == "https" {
        "br, gzip, deflate"
    } else {
        "gzip, deflate"
    };
    let mut request = Request::get(target)
        .header(header::HOST, host)
        .header(header::ACCEPT, "*/*")
        .header(header::ACCEPT_LANGUAGE, "*")
        .header("sec-fetch-mode", "cors")
        .header(header::USER_AGENT, "node")
        .header(header::ACCEPT_ENCODING, encodings)
        .header(header::CONNECTION, "close");
    if let Some(value) = authorization(url) {
        request = request.header(header::AUTHORIZATION, value);
    }
    Ok(sender
        .send_request(request.body(Empty::<Bytes>::new())?)
        .await?)
}

/// `http.request` of Node sends the name and the password of a URL.
fn authorization(url: &Url) -> Option<HeaderValue> {
    if url.username().is_empty() && url.password().is_none() {
        return None;
    }
    let decode = percent_encoding::percent_decode_str;
    let mut text: Vec<u8> = decode(url.username()).collect();
    text.push(b':');
    text.extend(decode(url.password().unwrap_or_default()));
    let mut value = HeaderValue::from_str(&format!("Basic {}", super::base64(&text, true))).ok()?;
    value.set_sensitive(true);
    Some(value)
}

/// The certificates of Mozilla, as Node has them, and those of `NODE_EXTRA_CA_CERTS`.
static TLS: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = std::env::var_os("NODE_EXTRA_CA_CERTS").filter(|path| !path.is_empty()) {
        match CertificateDer::pem_file_iter(&path) {
            Ok(certificates) => {
                roots.add_parsable_certificates(certificates.flatten());
            }
            Err(e) => complain(format_args!(
                "cannot read NODE_EXTRA_CA_CERTS ({}): {e}",
                path.display()
            )),
        }
    }
    let mut config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("it knows them")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
});

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    fn settings() -> ImageSettings {
        serde_json::from_value(serde_json::json!({
            "widths": [], "formats": [], "minimumCacheTtl": 0, "domains": [], "remotePatterns": [],
            "maximumRedirects": 0, "maximumResponseBody": 1_000_000, "allowLocalIp": true,
            "allowSvg": false, "contentSecurityPolicy": "", "contentDisposition": "",
            "maxInputPixels": 0, "timeoutInSeconds": 0, "mozjpeg": true, "keep": false,
        }))
        .expect("settings")
    }

    async fn get(encoding: &str, body: Vec<u8>, permits: usize) -> Result<Source, Failure> {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n{encoding}\r\n",
            body.len()
        );
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("a client");
            let _ = stream.read(&mut [0; 4096]).await;
            let _ = stream.write_all(&[head.as_bytes(), &body].concat()).await;
        });
        let (memory, settings) = (Arc::new(Semaphore::new(permits)), settings());
        let href = format!("http://127.0.0.1:{port}/");
        fetch(&href, &settings, 0, &memory).await
    }

    fn gzip(data: &[u8], level: Compression) -> Vec<u8> {
        let mut gzip = GzEncoder::new(vec![], level);
        gzip.write_all(data).expect("bytes");
        gzip.finish().expect("bytes")
    }

    const GZIP: &str = "content-encoding: gzip\r\n";

    #[tokio::test]
    async fn sec_7_the_limit_of_bytes_is_for_the_decoded_image() {
        for (size, is_allowed) in [(1_000_000, true), (1_000_001, false)] {
            let body = gzip(&vec![7; size], Compression::none());
            assert!(body.len() > 1_000_000);
            assert_eq!(get(GZIP, body, 1).await.is_ok(), is_allowed, "{size}");
        }
    }

    /// Gets a small body, while nobody may keep another large image in memory.
    async fn is_waiting(encoding: &str, body: Vec<u8>) -> bool {
        let got = tokio::time::timeout(Duration::from_secs(1), get(encoding, body, 0)).await;
        got.map(|got| got.map(|_| ()).expect("an image")).is_err()
    }

    #[tokio::test]
    async fn sec_7_a_small_body_that_grows_needs_the_right_to_use_memory() {
        assert!(!is_waiting("", vec![1; 1000]).await);
        let body = gzip(&vec![0; 900_000], Compression::best());
        assert!(body.len() < 2000);
        assert!(is_waiting(GZIP, body).await);
    }
}
