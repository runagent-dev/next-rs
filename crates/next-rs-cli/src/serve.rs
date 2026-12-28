//! `next-rs serve`: serves many builds, each at its own host names.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use next_rs_host::{App, Options, Redis};
use next_rs_supervisor::{Sleep, log};
use serde::Deserialize;

use crate::config::Mebibytes;
use crate::start::{own_program, redis_from_environment, resolve_address, run_server, worker};
use crate::{config, env_file};

pub const USAGE: &str = "\
usage: next-rs serve [-c <file>]

Serves many builds of `next-rs build` at one address. The host name of a request selects the app. An
app gets a worker when a request needs one, and sleeps when nobody used it for some time: then it needs
no memory, and its static files and unchanging prerendered pages still work.

  -c, --config <file>      the settings (default: ./next-rs.toml)

The file, with the default of each setting. Only `name`, `build` and `hosts` of an app are needed. A
relative path starts at the folder of the file:

  [server]
  listen = \"0.0.0.0:3000\"
  admin_socket = \"admin.sock\"   # for `next-rs status` (default: none)
  trusted_proxies = []          # whose x-forwarded-* headers to believe, such as \"10.0.0.0/8\"

  [defaults]                    # an app can have its own value of each, except drain_timeout
  idle_timeout = \"10m\"          # without a request, an open answer or `after` work
  start_timeout = \"30s\"
  drain_timeout = \"30s\"         # what open requests get when the server or a worker stops
  runtime = \"node\"              # or \"bun\", or a path
  memory_profile = \"balanced\"   # or \"compact\" or \"performance\"
  max_heap = \"2GiB\"             # for compact and balanced; Bun has no limit
  queue_limit = 256             # the requests that can wait for a worker; others get 503
  extras = []                   # what Next.js does not do, or \"all\". There is \"keep-revalidations\":
                                # what the app revalidated is still there after a restart
  redis = \"redis://host:6379\"  # the servers of an app share its cache there (default: none, or
                                # $NEXT_RS_REDIS, which keeps a password out of this file).
                                # \"\" turns it off for one app

  [cache]                       # of the pages and values that running apps make (default: no limits)
  disk_limit = \"5GiB\"           # of all apps together; the oldest go first
  memory_limit = \"64MiB\"        # of each worker, when cacheMaxMemorySize of the app is more

  [[apps]]
  name = \"shop\"
  build = \"/srv/shop/.next-rs\"
  hosts = [\"shop.example.com\"]  # a proxy in front must pass this name on in `host`;
                                # x-forwarded-host does not select an app
  env_file = \"shop.env\"         # the variables of the app (default: none)
  always_on = false             # true for an app with timers of its own: it never sleeps

An app gets no variable of this process except PATH, HOME, LANG, LC_ALL, TZ and TMPDIR.";

/// What a program needs to work at all. Everything else can be a secret of the server or of another
/// app (SEC-1).
const SHARED: [&str; 6] = ["PATH", "HOME", "LANG", "LC_ALL", "TZ", "TMPDIR"];

pub fn run(args: &[&str]) -> ExitCode {
    let file = match args {
        [] => config::DEFAULT_FILE,
        ["-c" | "--config", file] => file,
        _ => {
            log::error(format_args!("expected -c <file> only\n\n{USAGE}"));
            return ExitCode::from(2);
        }
    };
    match serve(file) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            log::error(format_args!("{e}"));
            ExitCode::FAILURE
        }
    }
}

fn serve(file: &str) -> Result<u8, Box<dyn std::error::Error>> {
    let config = config::load(file.as_ref())?;
    let drain = config.drain_timeout;
    let redis = redis_from_environment()?;
    let (mut builds, mut seen) = (HashMap::new(), HashMap::new());
    let mut apps = vec![];
    for app in config.apps {
        let name = app.name.clone();
        let mut app =
            to_serve(app, drain, redis.clone()).map_err(|e| format!("the app {name}: {e}"))?;
        for folder in ["", "files", "cache"] {
            // Each of them can be a link. What is missing has no pages to share.
            let path = app.build.join(folder);
            let Ok(folder) = path.canonicalize() else {
                if path.is_symlink() {
                    return Err(leads_nowhere(&name, &path).into());
                }
                continue;
            };
            // A worker writes there.
            if let Some(other) = builds.insert(folder.clone(), name.clone())
                && other != name
            {
                let folder = folder.display();
                let why = "They would share their cached pages. Give each app its own copy";
                return Err(
                    format!("{other} and {name} have the same build in {folder}. {why}").into(),
                );
            }
        }
        for path in written(&app.build) {
            // Also a hard link, as `cp -al` makes it, is the same file.
            let Ok(meta) = path.metadata() else {
                if path.is_symlink() {
                    return Err(leads_nowhere(&name, &path).into());
                }
                continue;
            };
            if let Some(other) = seen.insert((meta.dev(), meta.ino()), name.clone())
                && other != name
            {
                let (kind, path) = (
                    if meta.is_dir() { "folder" } else { "file" },
                    path.display(),
                );
                let why = "A worker writes to it. Give each app its own copy";
                return Err(format!("{other} and {name} share the {kind} {path}. {why}").into());
            }
        }
        app.worker.memory_cache = config.cache.memory_limit.map(Mebibytes::bytes);
        apps.push(app);
    }
    let proxies = config.server.trusted_proxies.iter().map(|range| {
        let network = range.parse();
        network.map_err(|e| format!("trusted_proxies: {e}"))
    });
    let options = Options {
        address: resolve_address(&config.server.listen)?,
        // As under `next start` behind a proxy: apps know their public name themselves.
        hostname: "localhost".to_owned(),
        trusted_proxies: proxies.collect::<Result<_, _>>()?,
        request_timeout: Duration::from_mins(5),
        drain_timeout: drain,
        program: own_program()?,
        admin_socket: config.server.admin_socket,
        cache_disk_limit: config.cache.disk_limit.map(Mebibytes::bytes),
    };
    run_server(apps, options)
}

fn leads_nowhere(app: &str, link: &Path) -> String {
    let link = link.display();
    let why = "A worker could make what is there, also for another app";
    format!("the app {app}: the link {link} leads nowhere. {why}")
}

/// Where Next.js writes in a build: its pages and the values of `fetch` (`file-system-cache.ts`), with the
/// folders that they are in. Each of them can be a link.
fn written(build: &Path) -> Vec<PathBuf> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Folders {
        project_dir: PathBuf,
        dist_dir: PathBuf,
    }
    // The server says what is wrong with a manifest.
    let text = std::fs::read(build.join("next-rs-manifest.json")).unwrap_or_default();
    let Ok(at) = serde_json::from_slice::<Folders>(&text) else {
        return vec![];
    };
    let dist = build.join("files").join(at.project_dir).join(at.dist_dir);
    let mut folders = vec![
        dist.join("server/route-cache"),
        dist.join("cache/fetch-cache"),
    ];
    let mut all = vec![dist.join("server"), dist.join("cache"), dist];
    // A link can lead back to a folder above it.
    let mut known = HashSet::new();
    while let Some(folder) = folders.pop() {
        let real = folder.canonicalize();
        // Also one that is missing, because it can be a link.
        all.push(folder.clone());
        if !real.is_ok_and(|real| known.insert(real)) {
            continue;
        }
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                all.push(path);
            }
        }
    }
    all
}

fn to_serve(app: config::App, drain: Duration, redis: Option<Redis>) -> Result<App, String> {
    let build = app.build.canonicalize();
    let build = build.map_err(|e| format!("cannot open the build {}: {e}", app.build.display()))?;
    let mut worker = worker(&build, app.runtime, app.memory_profile, app.max_heap);
    if !worker.script.is_file() {
        let script = worker.script.display();
        return Err(format!("{script} is missing. Build the app again"));
    }
    worker.name = Arc::from(app.name);
    worker.start_timeout = app.start_timeout;
    worker.queue_limit = Some(app.queue_limit);
    worker.keep_revalidations = app.extras.keep_revalidations;
    worker.sleep = if app.always_on {
        Sleep::AlwaysOn { drain }
    } else {
        let idle = app.idle_timeout;
        Sleep::After { idle, drain }
    };
    // One app does not decide for the others when the server stops.
    worker.manual_signals = false;
    worker.env = environment(app.env_file)?;
    Ok(App {
        redis: app.redis.map_or(redis, |address| address.0),
        build,
        hosts: Some(app.hosts),
        worker,
    })
}

fn environment(file: Option<PathBuf>) -> Result<Vec<(OsString, OsString)>, String> {
    let shared = SHARED.map(|name| std::env::var_os(name).map(|value| (name.into(), value)));
    let mut all: Vec<(OsString, OsString)> = shared.into_iter().flatten().collect();
    if let Some(file) = file {
        let shown = file.display();
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("cannot read {shown}: {e}"))?;
        let own = env_file::parse(&text).map_err(|e| format!("{shown}: {e}"))?;
        all.extend(
            own.into_iter()
                .map(|(name, value)| (name.into(), value.into())),
        );
    }
    Ok(all)
}
