//! `next-rs cache explain`: what the cache has for an address, and why (OBS-2).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use next_rs_supervisor::log;
use serde_json::Value;

use crate::config;
use crate::status::{ask, other, print, socket_of};

pub const USAGE: &str = "\
usage: next-rs cache explain <url> [--json] [-c <file> | --socket <path>]

Says what the next visit of an address gets from the cache of a running `next-rs serve`, such as
https://example.com/blog/hello, and why:

  hit      the version in the cache
  stale    the version in the cache once more, while a new one is made
  miss     a new version, and it waits for that
  none     something that is not in the cache of pages

The question makes no page and refreshes none. The middleware of the app runs for it, and an app that sleeps
starts when only the app knows the answer.

  --json                   everything, as JSON
  -c, --config <file>      the settings of the server, which name its admin_socket
                           (default: ./next-rs.toml)
  --socket <path>          the admin socket itself";

#[derive(Debug)]
struct Args<'a> {
    url: &'a str,
    is_json: bool,
    file: &'a str,
    socket: Option<PathBuf>,
}

fn parse<'a>(args: &[&'a str]) -> Result<Args<'a>, String> {
    let Some((&"explain", args)) = args.split_first() else {
        return Err("the only command of `cache` is `explain`".to_owned());
    };
    let (mut url, mut is_json) = (None, false);
    let (mut file, mut socket) = (config::DEFAULT_FILE, None);
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg {
            "--json" => is_json = true,
            "-c" | "--config" => file = value()?,
            "--socket" => socket = Some(PathBuf::from(value()?)),
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ if url.is_some() => return Err(format!("unexpected argument {arg}")),
            _ => url = Some(arg),
        }
    }
    Ok(Args {
        url: url.ok_or("name the address")?,
        is_json,
        file,
        socket,
    })
}

pub fn run(args: &[&str]) -> ExitCode {
    let args = match parse(args) {
        Ok(args) => args,
        Err(e) => {
            log::error(format_args!("{e}\n\n{USAGE}"));
            return ExitCode::from(2);
        }
    };
    let (url, is_json) = (args.url, args.is_json);
    match explain(args) {
        Ok(found) if is_json => print(&format!("{found:#}\n")),
        Ok(found) => print(&shown(url, &found)),
        Err(e) => {
            log::error(format_args!("{e}"));
            ExitCode::FAILURE
        }
    }
}

fn explain(args: Args) -> Result<Value, String> {
    let socket = args.socket.map_or_else(|| socket_of(args.file), Ok)?;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("url", args.url)
        .finish();
    let (status, text) = ask(&socket, &format!("GET /explain?{query}"))?;
    if status != 200 {
        return Err(text);
    }
    serde_json::from_str(&text).map_err(|_| other(&socket))
}

/// Such as `2h 5m 10s`.
fn time(seconds: u64) -> String {
    let parts = [
        (seconds / 86400, 'd'),
        (seconds / 3600 % 24, 'h'),
        (seconds / 60 % 60, 'm'),
        (seconds % 60, 's'),
    ];
    let parts = parts.iter().filter(|(count, _)| *count > 0);
    let parts: Vec<_> = parts
        .map(|(count, unit)| format!("{count}{unit}"))
        .collect();
    if parts.is_empty() {
        "0s".to_owned()
    } else {
        parts.join(" ")
    }
}

fn shown(url: &str, found: &Value) -> String {
    let text = |name: &str| found[name].as_str().map(str::to_owned);
    let tags = found["tags"].as_array().into_iter().flatten();
    // Next.js adds one for each path and layout. `--path` of `purge` is for those.
    let tags = tags.filter_map(Value::as_str);
    let tags: Vec<_> = tags.filter(|tag| !tag.starts_with("_N_T_")).collect();
    let mut out = format!("{url}: {}\n", text("result").unwrap_or_default());
    for (name, value) in [
        ("page", text("page")),
        ("age", found["ageSeconds"].as_u64().map(time)),
        (
            "tags",
            Some(tags.join(", ")).filter(|tags| !tags.is_empty()),
        ),
        ("why", text("reason")),
    ] {
        if let Some(value) = value {
            let _ = writeln!(out, "  {name:<5} {value}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn obs_2_the_explanation_in_words() {
        let found = json!({
            "result": "stale", "reason": "It is old", "page": "/blog/[slug]", "ageSeconds": 7510,
            "revalidateSeconds": 60, "tags": ["posts", "_N_T_/layout", "de"],
        });
        let expected = "\
/a: stale
  page  /blog/[slug]
  age   2h 5m 10s
  tags  posts, de
  why   It is old
";
        assert_eq!(shown("/a", &found), expected);
        let found = json!({ "result": "none", "reason": "A file", "page": null, "ageSeconds": null, "tags": [] });
        assert_eq!(shown("/a", &found), "/a: none\n  why   A file\n");
        assert_eq!((time(0), time(86400)), ("0s".to_owned(), "1d".to_owned()));
    }

    #[test]
    fn obs_2_options_of_cache_explain() {
        let args = parse(&["explain", "--json", "http://a.test/", "-c", "b.toml"]).expect("parses");
        assert_eq!(
            (args.url, args.is_json, args.file),
            ("http://a.test/", true, "b.toml")
        );
        for bad in [
            &["http://a.test/"][..],
            &["explain"],
            &["explain", "a", "b"],
            &["explain", "a", "-c"],
            &[],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
