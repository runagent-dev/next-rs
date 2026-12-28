//! `next-rs start`: serves one build.

use std::net::{SocketAddr, ToSocketAddrs as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use next_rs_host::{App, Network, Options, Redis, serve};
use next_rs_supervisor::{Config, Heap, Sleep, log};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use crate::build::worker_script;
use crate::config::{Cache, Mebibytes};
use crate::extras::Extras;

pub const USAGE: &str = "\
usage: next-rs start [<build>] [options]

Serves a build of `next-rs build` (default: ./.next-rs), as a replacement for `next start`. Static
files and prerendered pages need no JavaScript; the first other request starts the worker.

  -p, --port <n>           the port (default: $PORT, or 3000)
  -H, --hostname <name>    the address to listen on (default: 0.0.0.0)
  --runtime <path>         the JavaScript runtime of the worker: node (default) or bun. Test an app
                           on Bun before you serve it there
  --memory-profile <name>  compact: least memory, more garbage collection
                           balanced: in between
                           performance: the runtime's own limits (default)
                           Bun has no such limits, so these profiles do nothing there
  --max-heap <MiB>         the most JavaScript heap that a worker can grow to with the profiles
                           compact and balanced (default: 2048)
  --request-timeout <s>    the time that a client gets to send a request (default: 300)
  --drain-timeout <s>      the time that open requests get after SIGTERM or SIGINT (default: 30).
                           Keep it below the time after which your process manager kills
  --trusted-proxy <range>  believe the x-forwarded-* headers of this address or range, for example
                           10.0.0.0/8. Repeat it for more. Default: believe nobody
  --cache-disk-limit <MiB> the most that pages and values from the running app can have on disk.
                           The oldest go first (default: no limit)
  --cache-memory-limit <MiB>
                           the same in the memory of the worker, when cacheMaxMemorySize of the app
                           is more
  --extras <names>         what Next.js does not do, with commas between them, or all. Default: none
                           keep-revalidations: a page that the app revalidated does not come back
                           old when the server restarts before the next visit. Not yet for one that
                           is \"not found\" now

With an address in $NEXT_RS_REDIS, such as redis://user:password@host:6379, rediss:// for TLS or
unix:///run/redis.sock, all `next-rs start` with the same build share its cache there, without code in
the app. An app of `next-rs serve` shares with those of the same name. When Redis is down, each server
works alone. An app with a cacheHandler of its own keeps that one.
Give staging and production a Redis each: with the same build they would share their pages.";

/// The address of the shared cache. Not an option: everybody on the machine can see those.
pub fn redis_from_environment() -> Result<Option<Redis>, String> {
    let address = std::env::var("NEXT_RS_REDIS").unwrap_or_default();
    if address.is_empty() {
        return Ok(None);
    }
    let redis = address.parse();
    redis.map(Some).map_err(|e| format!("NEXT_RS_REDIS: {e}"))
}

struct Args {
    build: PathBuf,
    port: u16,
    hostname: Option<String>,
    runtime: PathBuf,
    profile: Profile,
    max_heap: u32,
    request_timeout: Duration,
    drain_timeout: Duration,
    trusted_proxies: Vec<Network>,
    extras: Extras,
    cache: Cache,
}

/// How a worker trades CPU for memory (RUN-3). Compact and balanced start with a small heap, and
/// the supervisor makes it larger for an app that needs it (RUN-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    Compact,
    Balanced,
    Performance,
}

impl Profile {
    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "compact" => Ok(Self::Compact),
            "balanced" => Ok(Self::Balanced),
            "performance" => Ok(Self::Performance),
            _ => Err(format!(
                "{text} is not a memory profile: compact, balanced or performance"
            )),
        }
    }

    /// The first heap limit, and the limit of the space for new objects, in MiB. V8 lets that
    /// space grow to 16 MiB, and three of them exist.
    fn limits(self) -> Option<(u32, u32)> {
        match self {
            Self::Compact => Some((128, 1)),
            Self::Balanced => Some((256, 4)),
            Self::Performance => None,
        }
    }
}

fn parse(args: &[&str], port: Option<&str>) -> Result<Args, String> {
    let number = |text: &str| {
        text.parse::<u16>()
            .map_err(|_| format!("{text} is not a port"))
    };
    let mebibytes = |text: &str| {
        let size = text.parse();
        size.map_err(|_| format!("{text} is not a number of MiB"))
    };
    let seconds = |text: &str| {
        let seconds = text.parse().map(Duration::from_secs);
        seconds.map_err(|_| format!("{text} is not a number of seconds"))
    };
    let mut out = Args {
        build: PathBuf::from(".next-rs"),
        port: port.map_or(Ok(3000), number)?,
        hostname: None,
        runtime: PathBuf::from("node"),
        profile: Profile::Performance,
        max_heap: 2048,
        request_timeout: Duration::from_mins(5),
        drain_timeout: Duration::from_secs(30),
        trusted_proxies: vec![],
        extras: Extras::default(),
        cache: Cache::default(),
    };
    let mut build = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        // `--name value` and `--name=value`.
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (*arg, None),
        };
        let mut value = || {
            inline
                .or_else(|| args.next().copied())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match name {
            "-p" | "--port" => out.port = number(value()?)?,
            "-H" | "--hostname" => out.hostname = Some(value()?.to_owned()),
            "--runtime" => out.runtime = PathBuf::from(value()?),
            "--memory-profile" => out.profile = Profile::parse(value()?)?,
            "--max-heap" => {
                out.max_heap = mebibytes(value()?)?;
            }
            "--cache-disk-limit" => {
                out.cache.disk_limit = Some(Mebibytes(mebibytes(value()?)?));
            }
            "--cache-memory-limit" => {
                out.cache.memory_limit = Some(Mebibytes(mebibytes(value()?)?));
            }
            "--request-timeout" => out.request_timeout = seconds(value()?)?,
            "--drain-timeout" => out.drain_timeout = seconds(value()?)?,
            "--trusted-proxy" => {
                let network = value()?.parse().map_err(|e| format!("{name}: {e}"))?;
                out.trusted_proxies.push(network);
            }
            "--extras" => out.extras = Extras::parse(value()?)?,
            _ if name.starts_with('-') => return Err(format!("unknown option {name}")),
            _ if build.is_some() => return Err(format!("unexpected argument {arg}")),
            _ => build = Some(PathBuf::from(arg)),
        }
    }
    if let Some(build) = build {
        out.build = build;
    }
    Ok(out)
}

pub fn run(args: &[&str]) -> ExitCode {
    let port = std::env::var("PORT").ok();
    let args = match parse(args, port.as_deref()) {
        Ok(args) => args,
        Err(e) => {
            log::error(format_args!("{e}\n\n{USAGE}"));
            return ExitCode::from(2);
        }
    };
    match start(args) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            log::error(format_args!("{e}"));
            ExitCode::FAILURE
        }
    }
}

/// Raises the limit of open files to the most that the system allows, as Node does. Each request
/// for the worker needs two. An error leaves the limit as it is.
fn raise_file_limit() {
    let limit = getrlimit(Resource::Nofile);
    // macOS says "no limit" and then refuses it.
    let most = limit.maximum.unwrap_or(1 << 20);
    if limit.current.is_some_and(|now| now < most) {
        let raised = Rlimit {
            current: Some(most),
            maximum: limit.maximum,
        };
        let _ = setrlimit(Resource::Nofile, raised);
    }
}

fn start(args: Args) -> Result<u8, Box<dyn std::error::Error>> {
    let build = args
        .build
        .canonicalize()
        .map_err(|e| format!("cannot open the build {}: {e}", args.build.display()))?;
    let options = Options {
        address: resolve(args.hostname.as_deref().unwrap_or("0.0.0.0"), args.port)?,
        hostname: args.hostname.unwrap_or_else(|| "localhost".to_owned()),
        trusted_proxies: args.trusted_proxies,
        request_timeout: args.request_timeout,
        drain_timeout: args.drain_timeout,
        program: own_program()?,
        admin_socket: None,
        cache_disk_limit: args.cache.disk_limit.map(Mebibytes::bytes),
    };
    if is_bun(&args.runtime) && args.profile.limits().is_some() {
        let name = format!("{:?}", args.profile).to_lowercase();
        log::error(format_args!(
            "Bun has no limit for its heap, so --memory-profile {name} does nothing"
        ));
    }
    let mut worker = worker(&build, args.runtime, args.profile, args.max_heap);
    worker.keep_revalidations = args.extras.keep_revalidations;
    worker.memory_cache = args.cache.memory_limit.map(Mebibytes::bytes);
    // One app: our environment is its environment, except for what is only for us.
    worker.env = std::env::vars_os()
        .filter(|(name, _)| !name.to_string_lossy().starts_with("NEXT_RS_"))
        .collect();
    let app = App {
        build,
        redis: redis_from_environment()?,
        hosts: None,
        worker,
    };
    run_server(vec![app], options)
}

/// Serves until a signal, and gives the exit code.
pub fn run_server(apps: Vec<App>, options: Options) -> Result<u8, Box<dyn std::error::Error>> {
    raise_file_limit();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let code = runtime.block_on(serve(apps, options));
    // Without this, a question to a name server that does not answer holds the process.
    runtime.shutdown_timeout(Duration::from_secs(1));
    code
}

/// The file of this program. On Linux the link works also after an update replaced the file.
pub fn own_program() -> std::io::Result<PathBuf> {
    let link = PathBuf::from("/proc/self/exe");
    if link.exists() {
        return Ok(link);
    }
    std::env::current_exe()
}

/// Bun accepts the flags of V8 and ignores them.
fn is_bun(runtime: &Path) -> bool {
    runtime.file_stem().is_some_and(|name| name == "bun")
}

/// The worker of a build, as `start` runs it and still without an environment.
pub fn worker(build: &Path, runtime: PathBuf, profile: Profile, max_heap: u32) -> Config {
    // Bun has no limit for its heap.
    let limits = profile.limits().filter(|_| !is_bun(&runtime));
    Config {
        name: Arc::default(),
        sleep: Sleep::Never,
        queue_limit: None,
        runtime,
        flags: limits
            .map(|(_, young)| format!("--max-semi-space-size={young}").into())
            .into_iter()
            .collect(),
        heap: limits.map(|(start, _)| Heap {
            start: start.min(max_heap),
            cap: max_heap,
        }),
        script: worker_script(build),
        build: build.to_owned(),
        env: vec![],
        start_timeout: Duration::from_secs(30),
        keep_revalidations: false,
        store: None,
        memory_cache: None,
        manual_signals: std::env::var_os("NEXT_MANUAL_SIG_HANDLE").is_some_and(|v| !v.is_empty()),
    }
}

/// The address in a text such as `0.0.0.0:3000`.
pub fn resolve_address(text: &str) -> Result<SocketAddr, String> {
    let example = "is not an address with a port, such as 0.0.0.0:3000";
    let (host, port) = text
        .rsplit_once(':')
        .ok_or_else(|| format!("`{text}` {example}"))?;
    let port = port.parse().map_err(|_| format!("`{text}` {example}"))?;
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    resolve(host, port)
}

fn resolve(hostname: &str, port: u16) -> Result<SocketAddr, String> {
    (hostname, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot find the address of {hostname}: {e}"))?
        .next()
        .ok_or_else(|| format!("{hostname} has no address"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_3_bun_gets_no_flags_of_v8() {
        let config = |runtime: &str| {
            worker(
                Path::new("b"),
                PathBuf::from(runtime),
                Profile::Compact,
                2048,
            )
        };
        for bun in ["bun", "/opt/bun/bin/bun"] {
            assert!(config(bun).flags.is_empty() && config(bun).heap.is_none());
        }
        for node in ["node", "/home/bun/node"] {
            assert!(!config(node).flags.is_empty() && config(node).heap.is_some());
        }
    }

    #[test]
    fn run_2_options_of_start() {
        let args = [
            "b",
            "-p",
            "80",
            "--runtime=bun",
            "--trusted-proxy",
            "10.0.0.0/8",
        ];
        let args = parse(&args, Some("1")).expect("parses");
        assert_eq!((args.port, args.build), (80, PathBuf::from("b")));
        assert_eq!(args.runtime, PathBuf::from("bun"));
        assert_eq!(args.trusted_proxies.len(), 1);
        let args = parse(&[], None).expect("parses");
        assert_eq!((args.port, args.runtime), (3000, PathBuf::from("node")));
        for bad in [
            &["-p"][..],
            &["-p", "x"],
            &["--no"],
            &["a", "b"],
            &["--trusted-proxy", "x"],
            &["--memory-profile", "tiny"],
            &["--drain-timeout", "soon"],
            &["--extras", "no-such"],
        ] {
            assert!(parse(bad, None).is_err(), "{bad:?}");
        }
    }
}
