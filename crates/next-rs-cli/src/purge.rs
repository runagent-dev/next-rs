//! `next-rs purge`: makes pages of a running app new (CAC-9).

use std::path::PathBuf;
use std::process::ExitCode;

use next_rs_supervisor::log;

use crate::config;
use crate::status::{ask, socket_of};

pub const USAGE: &str = "\
usage: next-rs purge <app> [--path <path>]... [--tag <tag>]... [-c <file> | --socket <path>]

Makes pages or values of an app of a running `next-rs serve` new, without code in the app: the next visit
gets a new version. As `revalidatePath` and `revalidateTag` of Next.js do it, or `res.revalidate()` for a
page of the Pages Router. Servers that share a cache in Redis all hear of it. Without Redis, a page that
is \"not found\" now can come back when the app sleeps or restarts.

  --path <path>            a page, such as /blog/hello, or all pages of a route, such as '/blog/[slug]'.
                           Without the basePath of the app
  --tag <tag>              everything with this cache tag
  -c, --config <file>      the settings of the server, which name its admin_socket
                           (default: ./next-rs.toml)
  --socket <path>          the admin socket itself";

#[derive(Debug)]
struct Args<'a> {
    app: &'a str,
    /// `path` or `tag`, and its value.
    what: Vec<(&'static str, &'a str)>,
    file: &'a str,
    socket: Option<PathBuf>,
}

fn parse<'a>(args: &[&'a str]) -> Result<Args<'a>, String> {
    let (mut app, mut what) = (None, vec![]);
    let (mut file, mut socket) = (config::DEFAULT_FILE, None);
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg, None),
        };
        let mut value = || {
            let value = inline.or_else(|| args.next());
            value.ok_or_else(|| format!("{name} needs a value"))
        };
        match name {
            "--path" => what.push(("path", value()?)),
            "--tag" => what.push(("tag", value()?)),
            "-c" | "--config" => file = value()?,
            "--socket" => socket = Some(PathBuf::from(value()?)),
            _ if name.starts_with('-') => return Err(format!("unknown option {name}")),
            _ if app.is_some() => return Err(format!("unexpected argument {arg}")),
            _ => app = Some(arg),
        }
    }
    if what.is_empty() {
        return Err("name what to make new, with --path or --tag".to_owned());
    }
    Ok(Args {
        app: app.ok_or("name the app")?,
        what,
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
    match purge(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error(format_args!("{e}"));
            ExitCode::FAILURE
        }
    }
}

fn purge(args: Args) -> Result<(), String> {
    let socket = args.socket.map_or_else(|| socket_of(args.file), Ok)?;
    for (kind, value) in args.what {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("app", args.app)
            .append_pair(kind, value)
            .finish();
        let (status, text) = ask(&socket, &format!("POST /purge?{query}"))?;
        if status != 200 {
            return Err(format!("{value}: {text}"));
        }
        log::info(format_args!("{value} is new on the next visit"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cac_9_options_of_purge() {
        let args = ["--tag=a=b", "shop", "--path", "/", "--tag", "c"];
        let args = parse(&args).expect("parses");
        assert_eq!(args.app, "shop");
        assert_eq!(args.what, [("tag", "a=b"), ("path", "/"), ("tag", "c")]);
        for bad in [
            &["shop"][..],
            &["--tag", "a"],
            &["shop", "--tag"],
            &["shop", "other", "--tag", "a"],
            &["shop", "--tag", "a", "--all"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
