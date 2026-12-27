//! Reads `next-rs.toml` (docs/prd.md, "CLI and configuration"). A setting that this version does not
//! have is an error, so that nobody relies on one that does nothing.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use next_rs_host::Redis;
use serde::Deserialize;

use crate::extras::Extras;
use crate::start::Profile;

pub const DEFAULT_FILE: &str = "next-rs.toml";

/// A time such as `10m`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Time(pub Duration);

impl TryFrom<String> for Time {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let (number, unit) = split_unit(&text);
        let milliseconds = match unit {
            "ms" => 1,
            "s" => 1000,
            "m" => 60 * 1000,
            "h" => 60 * 60 * 1000,
            _ => 0,
        };
        let time = number.and_then(|n: u64| n.checked_mul(milliseconds));
        // Far above any useful time, and far below what a clock can hold.
        let time = time.filter(|ms| (1..=1 << 40).contains(ms));
        let time = time.map(|ms| Self(Duration::from_millis(ms)));
        time.ok_or_else(|| {
            format!("`{text}` is not a time above zero, such as 500ms, 30s, 10m or 2h")
        })
    }
}

/// A size in MiB, from a text such as `512MiB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Mebibytes(pub u32);

impl TryFrom<String> for Mebibytes {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let (number, unit) = split_unit(&text);
        let factor = match unit {
            "MiB" => 1,
            "GiB" => 1024,
            _ => 0,
        };
        let size = number.and_then(|n: u32| n.checked_mul(factor));
        let size = size.filter(|size| *size > 0).map(Self);
        size.ok_or_else(|| format!("`{text}` is not a size above zero, such as 512MiB or 2GiB"))
    }
}

/// Where apps share their cache. An empty text is nowhere, for one app of many.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct RedisAddress(pub Option<Redis>);

impl TryFrom<String> for RedisAddress {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, &'static str> {
        if text.is_empty() {
            return Ok(Self(None));
        }
        text.parse().map(|redis| Self(Some(redis)))
    }
}

impl Mebibytes {
    pub fn bytes(self) -> u64 {
        u64::from(self.0) << 20
    }
}

/// `[cache]`: what Next.js keeps of the pages and values that the running apps make. Without a limit, it is
/// as in Next.js.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Cache {
    /// Of all apps together.
    pub disk_limit: Option<Mebibytes>,
    /// Of each worker.
    pub memory_limit: Option<Mebibytes>,
}

fn split_unit<T: std::str::FromStr>(text: &str) -> (Option<T>, &str) {
    let digits = text.find(|c: char| !c.is_ascii_digit());
    let (number, unit) = text.split_at(digits.unwrap_or(text.len()));
    (number.parse().ok(), unit)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    server: Server,
    #[serde(default)]
    defaults: Defaults,
    #[serde(default)]
    cache: Cache,
    apps: Vec<AppTable>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Server {
    pub listen: String,
    pub admin_socket: Option<PathBuf>,
    pub trusted_proxies: Vec<String>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:3000".to_owned(),
            admin_socket: None,
            trusted_proxies: vec![],
        }
    }
}

/// `[defaults]`: of every app that does not say it itself.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Defaults {
    drain_timeout: Option<Time>,
    idle_timeout: Option<Time>,
    start_timeout: Option<Time>,
    runtime: Option<PathBuf>,
    memory_profile: Option<Profile>,
    max_heap: Option<Mebibytes>,
    queue_limit: Option<NonZeroUsize>,
    extras: Option<Extras>,
    redis: Option<RedisAddress>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppTable {
    name: String,
    build: PathBuf,
    hosts: Vec<String>,
    env_file: Option<PathBuf>,
    #[serde(default)]
    always_on: bool,
    idle_timeout: Option<Time>,
    start_timeout: Option<Time>,
    runtime: Option<PathBuf>,
    memory_profile: Option<Profile>,
    max_heap: Option<Mebibytes>,
    queue_limit: Option<NonZeroUsize>,
    extras: Option<Extras>,
    redis: Option<RedisAddress>,
}

/// The whole file, checked and with the defaults in each app.
#[derive(Debug)]
pub struct Config {
    pub server: Server,
    pub drain_timeout: Duration,
    pub cache: Cache,
    pub apps: Vec<App>,
}

#[derive(Debug)]
pub struct App {
    pub name: String,
    pub build: PathBuf,
    /// In small letters, without a port.
    pub hosts: Vec<String>,
    pub env_file: Option<PathBuf>,
    pub always_on: bool,
    pub idle_timeout: Duration,
    pub start_timeout: Duration,
    pub runtime: PathBuf,
    pub memory_profile: Profile,
    /// In MiB.
    pub max_heap: u32,
    pub queue_limit: usize,
    pub extras: Extras,
    /// `None` when the file does not say it.
    pub redis: Option<RedisAddress>,
}

/// Reads the file. Its relative paths start at its own folder.
pub fn load(file: &Path) -> Result<Config, String> {
    let shown = file.display();
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read {shown}: {e}. Name the file with -c"))?;
    let folder = std::path::absolute(file).map_err(|e| format!("{shown}: {e}"))?;
    let folder = folder.parent().unwrap_or(Path::new("/"));
    parse(&text, folder).map_err(|e| format!("{shown}: {}", e.trim_end()))
}

/// What an error can name.
const SETTINGS: [&str; 23] = [
    "server",
    "defaults",
    "apps",
    "listen",
    "admin_socket",
    "trusted_proxies",
    "name",
    "build",
    "hosts",
    "env_file",
    "always_on",
    "drain_timeout",
    "idle_timeout",
    "start_timeout",
    "runtime",
    "memory_profile",
    "max_heap",
    "queue_limit",
    "extras",
    "redis",
    "cache",
    "disk_limit",
    "memory_limit",
];

/// Without the text of the line, which can be a secret (SEC-1). Of that, only the name of a setting.
fn describe(text: &str, error: &toml::de::Error) -> String {
    let message = error.message();
    // `invalid type: string "<the value>", expected a boolean`
    let message = match message.rsplit_once(", expected ") {
        Some((start, expected)) if start.starts_with("invalid ") => format!("expected {expected}"),
        _ => message.to_owned(),
    };
    let before = error.span().and_then(|span| text.get(..span.start));
    let Some(line) = before.map(|before| before.matches('\n').count()) else {
        return message;
    };
    let words = text.lines().nth(line).unwrap_or_default();
    let word = words.split(['=', ']']).next().unwrap_or_default();
    let word = word.trim_matches([' ', '\t', '[']);
    let setting = SETTINGS.iter().find(|name| **name == word);
    let line = line + 1;
    match setting.filter(|name| !message.contains(&format!("`{name}`"))) {
        Some(name) => format!("line {line}: `{name}`: {message}"),
        None => format!("line {line}: {message}"),
    }
}

fn parse(text: &str, folder: &Path) -> Result<Config, String> {
    let File {
        mut server,
        defaults,
        cache,
        apps,
    } = toml::from_str(text).map_err(|e| describe(text, &e))?;
    if apps.is_empty() {
        return Err("there is no app. Add one with [[apps]]".to_owned());
    }
    if let Some(socket) = &mut server.admin_socket {
        *socket = folder.join(&*socket);
    }
    let mut names = HashSet::new();
    let mut by_host = HashMap::new();
    let mut checked = vec![];
    for app in apps {
        let name = app.name.clone();
        let app = check(app, &defaults, folder).map_err(|e| format!("the app `{name}` {e}"))?;
        if !names.insert(name.clone()) {
            return Err(format!("two apps have the name `{name}`"));
        }
        for host in &app.hosts {
            // An app can say a name twice, such as with a capital letter.
            if let Some(other) = by_host.insert(host.clone(), name.clone())
                && other != name
            {
                return Err(format!(
                    "the host `{host}` leads to `{other}` and to `{name}`. It can lead to one app only"
                ));
            }
        }
        checked.push(app);
    }
    let drain = defaults.drain_timeout.map(|time| time.0);
    Ok(Config {
        server,
        drain_timeout: drain.unwrap_or(Duration::from_secs(30)),
        cache,
        apps: checked,
    })
}

fn check(app: AppTable, defaults: &Defaults, folder: &Path) -> Result<App, String> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if app.name.is_empty() || !app.name.chars().all(is_part) {
        return Err("needs a name of letters, digits, `-`, `_` and `.` only".to_owned());
    }
    if app.hosts.is_empty() {
        return Err("needs a name in `hosts`, or no request can reach it".to_owned());
    }
    let hosts = app.hosts.iter().map(|host| host_name(host));
    let time = |own: Option<Time>, default: Option<Time>, seconds| {
        own.or(default)
            .map_or(Duration::from_secs(seconds), |time| time.0)
    };
    let runtime = app.runtime.or_else(|| defaults.runtime.clone());
    let runtime = runtime.unwrap_or_else(|| PathBuf::from("node"));
    let max_heap = app.max_heap.or(defaults.max_heap);
    let profile = app.memory_profile.or(defaults.memory_profile);
    Ok(App {
        hosts: hosts.collect::<Result<_, _>>()?,
        build: folder.join(app.build),
        env_file: app.env_file.map(|file| folder.join(file)),
        always_on: app.always_on,
        idle_timeout: time(app.idle_timeout, defaults.idle_timeout, 600),
        start_timeout: time(app.start_timeout, defaults.start_timeout, 30),
        // A name alone is a program in $PATH.
        runtime: if runtime.components().count() > 1 {
            folder.join(runtime)
        } else {
            runtime
        },
        memory_profile: profile.unwrap_or(Profile::Balanced),
        max_heap: max_heap.map_or(2048, |size| size.0),
        queue_limit: app
            .queue_limit
            .or(defaults.queue_limit)
            .map_or(256, usize::from),
        extras: app.extras.or(defaults.extras).unwrap_or_default(),
        redis: app.redis.or_else(|| defaults.redis.clone()),
        name: app.name,
    })
}

/// A name as the server compares it with the `host` header.
fn host_name(text: &str) -> Result<String, String> {
    let name = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
    let is_address = text.starts_with('[') && text.ends_with(']');
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if is_address || (!name.is_empty() && name.chars().all(is_part)) {
        return Ok(name);
    }
    Err(format!(
        "has the host `{text}`. A host is a name such as shop.example.com, without `http://`, a port or `*`"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: &str = r#"
        [server]
        listen = "127.0.0.1:8080"
        admin_socket = "run/admin.sock"
        trusted_proxies = ["127.0.0.1/32"]

        [defaults]
        idle_timeout = "5m"
        runtime = "bun"
        memory_profile = "compact"

        [[apps]]
        name = "shop"
        build = "/srv/shop"
        hosts = ["Shop.example.com", "www.shop.example.com."]
        env_file = "shop.env"

        [[apps]]
        name = "jobs"
        build = "jobs/current"
        hosts = ["jobs.example.com"]
        always_on = true
        idle_timeout = "90s"
        runtime = "./node"
        memory_profile = "performance"
        max_heap = "1GiB"
        queue_limit = 7
    "#;

    #[test]
    fn app_1_an_app_takes_what_it_does_not_say_from_the_defaults() {
        let config = parse(TWO, Path::new("/etc/next-rs")).expect("parses");
        assert_eq!(config.server.listen, "127.0.0.1:8080");
        let socket = config.server.admin_socket.expect("a socket");
        assert_eq!(socket, Path::new("/etc/next-rs/run/admin.sock"));
        let [shop, jobs] = &config.apps[..] else {
            panic!("{:?}", config.apps)
        };
        assert_eq!(shop.hosts, ["shop.example.com", "www.shop.example.com"]);
        assert_eq!(shop.build, Path::new("/srv/shop"));
        let env_file = shop.env_file.as_deref();
        assert_eq!(env_file, Some(Path::new("/etc/next-rs/shop.env")));
        assert_eq!(shop.idle_timeout, Duration::from_mins(5));
        assert_eq!(shop.runtime, Path::new("bun"));
        assert_eq!(shop.memory_profile, Profile::Compact);
        // The defaults of docs/prd.md.
        assert_eq!((shop.queue_limit, shop.max_heap), (256, 2048));
        assert_eq!(shop.start_timeout, Duration::from_secs(30));
        assert_eq!(config.drain_timeout, Duration::from_secs(30));
        assert_eq!(jobs.build, Path::new("/etc/next-rs/jobs/current"));
        assert_eq!(jobs.runtime, Path::new("/etc/next-rs/./node"));
        assert_eq!(jobs.idle_timeout, Duration::from_secs(90));
        assert_eq!(jobs.memory_profile, Profile::Performance);
        assert_eq!((jobs.queue_limit, jobs.max_heap), (7, 1024));
        assert!(jobs.always_on && !shop.always_on);
    }

    #[test]
    fn app_2_an_app_sleeps_after_ten_minutes_by_default() {
        let app = "[[apps]]\nname = 'a'\nbuild = 'a'\nhosts = ['a.test']";
        let config = parse(app, Path::new("/")).expect("parses");
        assert_eq!(config.apps[0].idle_timeout, Duration::from_mins(10));
        assert_eq!(config.apps[0].memory_profile, Profile::Balanced);
        assert_eq!(config.server.listen, "0.0.0.0:3000");
    }

    #[test]
    fn cac_3_an_app_selects_its_extras_and_has_none_by_default() {
        let app =
            |own: &str| format!("[[apps]]\nname = 'a'\nbuild = 'a'\nhosts = ['a.test']\n{own}");
        let kept = |text: &str| {
            let config = parse(text, Path::new("/"));
            config.map(|config| config.apps[0].extras.keep_revalidations)
        };
        let all = "[defaults]\nextras = 'all'\n";
        assert_eq!(kept(&app("")), Ok(false));
        assert_eq!(kept(&app("extras = 'all'")), Ok(true));
        assert_eq!(kept(&app("extras = ['keep-revalidations']")), Ok(true));
        assert_eq!(kept(&format!("{all}{}", app(""))), Ok(true));
        // Its own word counts.
        assert_eq!(kept(&format!("{all}{}", app("extras = []"))), Ok(false));
        for bad in ["'hunter2'", "['hunter2']", "7"] {
            let error = kept(&app(&format!("extras = {bad}"))).expect_err(bad);
            assert!(error.starts_with("line 5: `extras`: "), "{error}");
            assert!(
                !error.contains("hunter2") && error.contains("all"),
                "{error}"
            );
        }
    }

    #[test]
    fn cac_8_an_app_selects_its_redis_and_has_none_by_default() {
        let app =
            |own: &str| format!("[[apps]]\nname = 'a'\nbuild = 'a'\nhosts = ['a.test']\n{own}");
        // Whether the file says something, and whether that is an address.
        let redis = |text: &str| {
            let config = parse(text, Path::new("/"))?;
            Ok(config.apps[0]
                .redis
                .as_ref()
                .map(|address| address.0.is_some()))
        };
        let all = "[defaults]\nredis = 'redis://10.0.0.1'\n";
        assert_eq!(redis(&app("")), Ok(None));
        assert_eq!(
            redis(&app("redis = 'rediss://u:p@host:7/1'")),
            Ok(Some(true))
        );
        assert_eq!(
            redis(&app("redis = 'unix:///run/redis.sock'")),
            Ok(Some(true))
        );
        assert_eq!(redis(&format!("{all}{}", app(""))), Ok(Some(true)));
        assert_eq!(
            redis(&format!("{all}{}", app("redis = ''"))),
            Ok(Some(false))
        );
        let error: String = redis(&app("redis = 'hunter2'")).expect_err("not an address");
        assert!(error.starts_with("line 5: `redis`: expected"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn cac_6_the_cache_has_a_limit_only_when_the_file_has_one() {
        let app = "[[apps]]\nname = 'a'\nbuild = 'a'\nhosts = ['a.test']\n";
        let cache = |own: &str| parse(&format!("{own}{app}"), Path::new("/")).map(|c| c.cache);
        let none = cache("").expect("parses");
        assert_eq!((none.disk_limit, none.memory_limit), (None, None));
        let both = "[cache]\ndisk_limit = '5GiB'\nmemory_limit = '64MiB'\n";
        let both = cache(both).expect("parses");
        assert_eq!(both.disk_limit.map(Mebibytes::bytes), Some(5 << 30));
        assert_eq!(both.memory_limit.map(Mebibytes::bytes), Some(64 << 20));
        let error = cache("[cache]\ndisk_limit = 5\n").expect_err("no unit");
        assert!(error.starts_with("line 2: `disk_limit`"), "{error}");
    }

    #[test]
    fn app_1_an_app_can_say_a_host_twice() {
        let one = "\"jobs.example.com\"";
        let text = TWO.replace(one, &format!("{one}, \"Jobs.example.com.\""));
        assert_ne!(text, TWO);
        parse(&text, Path::new("/")).expect("the same app");
    }

    #[test]
    fn sec_1_an_error_in_the_config_does_not_show_its_text() {
        let text = TWO.replace("[[apps]]", "[[apps]]\nenv = { DB = \"hunter2\" }");
        let error = parse(&text, Path::new("/")).expect_err("no such setting");
        assert!(!error.contains("hunter2"), "{error}");
        assert!(error.contains("`env`"), "{error}");
        let line = text.lines().position(|l| l.starts_with("env =")).unwrap() + 1;
        assert!(error.starts_with(&format!("line {line}: ")), "{error}");
        // A value of the wrong type.
        let text = TWO.replacen("[[apps]]", "[[apps]]\nalways_on = \"hunter2, expected\"", 1);
        let error = parse(&text, Path::new("/")).expect_err("no boolean");
        assert!(!error.contains("hunter2"), "{error}");
        assert!(error.contains("`always_on`: expected a boolean"), "{error}");
        let error = parse("[apps]\nname = 1", Path::new("/")).expect_err("one bracket");
        assert_eq!(error, "line 1: `apps`: expected a sequence");
    }

    #[test]
    fn app_1_a_config_that_cannot_work_says_why() {
        let change = |from: &str, to: &str| {
            assert_eq!(TWO.matches(from).count(), 1, "{from}");
            let error = parse(&TWO.replace(from, to), Path::new("/")).expect_err(to);
            error.to_lowercase()
        };
        for (from, to, why) in [
            // A typing error, and settings of later phases.
            (
                "idle_timeout = \"5m\"",
                "idle_timout = \"5m\"",
                "idle_timout",
            ),
            ("queue_limit = 7", "max_workers = 2", "max_workers"),
            ("[defaults]", "[deploys]", "deploys"),
            ("queue_limit = 7", "queue_limit = 0", "nonzero"),
            ("queue_limit = 7", "queue_limit = -7", "`queue_limit`"),
            (
                "name = \"jobs\"",
                "name = \"shop\"",
                "two apps have the name `shop`",
            ),
            ("name = \"jobs\"", "name = \"a b\"", "needs a name"),
            (
                "\"jobs.example.com\"",
                "\"SHOP.example.com\"",
                "leads to `shop` and to `jobs`",
            ),
            ("\"jobs.example.com\"", "", "needs a name in `hosts`"),
            (
                "\"jobs.example.com\"",
                "\"*.example.com\"",
                "has the host `*.example.com`",
            ),
            (
                "\"jobs.example.com\"",
                "\"http://a.test\"",
                "has the host `http://a.test`",
            ),
            (
                "\"jobs.example.com\"",
                "\"a.test:80\"",
                "has the host `a.test:80`",
            ),
            ("\"90s\"", "\"90\"", "`90` is not a time"),
            ("\"90s\"", "\"0s\"", "`0s` is not a time"),
            ("\"90s\"", "\"99999999999999999h\"", "is not a time"),
            ("\"1GiB\"", "\"1GB\"", "`1gb` is not a size"),
            ("\"performance\"", "\"fast\"", "fast"),
        ] {
            let error = change(from, to);
            assert!(error.contains(why), "{to}: {error}");
        }
        assert!(parse("apps = []", Path::new("/")).is_err());
    }

    #[test]
    fn app_1_times_and_sizes() {
        let time = |text: &str| Time::try_from(text.to_owned()).map(|time| time.0);
        assert_eq!(time("250ms"), Ok(Duration::from_millis(250)));
        assert_eq!(time("2h"), Ok(Duration::from_hours(2)));
        assert!(time("-1s").is_err() && time("").is_err() && time("1 s").is_err());
        let size = |text: &str| Mebibytes::try_from(text.to_owned()).map(|size| size.0);
        assert_eq!((size("512MiB"), size("2GiB")), (Ok(512), Ok(2048)));
        assert!(size("5000000GiB").is_err());
    }
}
