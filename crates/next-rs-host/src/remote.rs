//! Connections to other servers, with TLS when the address asks for it.

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use next_rs_supervisor::log;
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::sleep;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Connects to one of the addresses. With a host, its certificate must be for that host: a name, or an
/// address, of IPv6 with or without brackets.
pub async fn open(addresses: &[SocketAddr], secure: Option<&str>) -> io::Result<Box<dyn Stream>> {
    let stream = connect(addresses).await?;
    let _ = stream.set_nodelay(true);
    let Some(host) = secure else {
        return Ok(Box::new(stream));
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let name = match host.parse::<IpAddr>() {
        Ok(ip) => ServerName::from(ip),
        Err(_) => ServerName::try_from(host.to_owned()).map_err(io::Error::other)?,
    };
    let connector = TlsConnector::from(Arc::clone(&TLS));
    Ok(Box::new(connector.connect(name, stream).await?))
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

/// The certificates of Mozilla, as Node has them, and those of `NODE_EXTRA_CA_CERTS`.
static TLS: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = std::env::var_os("NODE_EXTRA_CA_CERTS").filter(|path| !path.is_empty()) {
        match CertificateDer::pem_file_iter(&path) {
            Ok(certificates) => {
                roots.add_parsable_certificates(certificates.flatten());
            }
            Err(e) => log::error(format_args!(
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
