//! `next-rs status`: what the apps of `next-rs serve` do and use (OBS-1).

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use next_rs_supervisor::log;
use serde_json::Value;

use crate::config;

pub const USAGE: &str = "\
usage: next-rs status [--json] [-c <file> | --socket <path>]

Shows each app of a running `next-rs serve`: its state, the memory and processor time of its worker, its
requests, and the time that its last start took.

  --json                   everything, as JSON
  -c, --config <file>      the settings of the server, which name its admin_socket
                           (default: ./next-rs.toml)
  --socket <path>          the admin socket itself";

pub fn run(args: &[&str]) -> ExitCode {
    let mut is_json = false;
    let mut file = config::DEFAULT_FILE;
    let mut socket = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match (*arg, args.as_slice().first()) {
            ("--json", _) => is_json = true,
            ("-c" | "--config", Some(value)) => {
                file = value;
                args.next();
            }
            ("--socket", Some(value)) => {
                socket = Some(PathBuf::from(value));
                args.next();
            }
            _ => {
                log::error(format_args!("unexpected argument {arg}\n\n{USAGE}"));
                return ExitCode::from(2);
            }
        }
    }
    let status = socket
        .map_or_else(|| socket_of(file), Ok)
        .and_then(|s| state(&s));
    match status {
        Ok(status) if is_json => print(&format!("{status:#}\n")),
        Ok(status) => print(&table(&status)),
        Err(e) => {
            log::error(format_args!("{e}"));
            ExitCode::FAILURE
        }
    }
}

/// `println!` panics when the reader is gone, as with `| head`.
pub fn print(text: &str) -> ExitCode {
    let _ = std::io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}

pub fn socket_of(file: &str) -> Result<PathBuf, String> {
    let socket = config::load(file.as_ref())?.server.admin_socket;
    socket.ok_or_else(|| {
        format!("{file} has no admin_socket. Add one to its [server] table and restart the server")
    })
}

fn state(socket: &Path) -> Result<Value, String> {
    let (status, body) = ask(socket, "GET /status")?;
    let body = serde_json::from_str(&body).ok();
    body.filter(|_| status == 200).ok_or_else(|| other(socket))
}

pub fn other(socket: &Path) -> String {
    let shown = socket.display();
    format!("what answers at {shown} is not `next-rs serve` of this version")
}

/// Asks the server for something, such as `GET /status`. Gives the status and the text of the answer.
pub fn ask(socket: &Path, what: &str) -> Result<(u16, String), String> {
    let shown = socket.display();
    let mut stream = UnixStream::connect(socket)
        .map_err(|e| format!("no server answers at {shown}: {e}. Does `next-rs serve` run?"))?;
    let mut answer = String::new();
    // An app that sleeps may have to start and to render.
    let limit = Some(Duration::from_mins(1));
    stream
        .set_read_timeout(limit)
        // HTTP/1.0, so that the end of the answer is the end of the connection.
        .and_then(|()| stream.write_all(format!("{what} HTTP/1.0\r\n\r\n").as_bytes()))
        .and_then(|()| stream.read_to_string(&mut answer))
        .map_err(|e| format!("the server at {shown} does not answer: {e}"))?;
    let parts = answer.split_once("\r\n\r\n").and_then(|(head, body)| {
        let status = head.split(' ').nth(1)?.parse().ok()?;
        Some((status, body.to_owned()))
    });
    parts.ok_or_else(|| other(socket))
}

/// One line for each app.
fn table(status: &Value) -> String {
    let number = |value: &Value| value.as_f64().unwrap_or_default();
    let mib = |value: &Value| format!("{:.0} MiB", number(value) / f64::from(1 << 20));
    let mut rows = vec![
        [
            "APP",
            "STATE",
            "MEMORY",
            "CPU",
            "REQUESTS",
            "WAKES",
            "LAST WAKE",
            "CRASHES",
        ]
        .map(str::to_owned),
    ];
    for app in status["apps"].as_array().into_iter().flatten() {
        let text = |name: &str| app[name].as_str().unwrap_or_default().to_owned();
        let last_wake = match app["lastWakeMs"].as_f64() {
            Some(ms) => format!("{ms:.0} ms"),
            None => "-".to_owned(),
        };
        rows.push([
            text("name"),
            text("state"),
            mib(&app["memoryBytes"]),
            format!("{:.1} s", number(&app["cpuSeconds"])),
            app["requests"].to_string(),
            app["wakes"].to_string(),
            last_wake,
            app["crashes"].to_string(),
        ]);
    }
    let width = |column: usize| rows.iter().map(|row| row[column].len()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..rows[0].len()).map(width).collect();
    let mut out = String::new();
    for row in &rows {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(line, "{cell:<width$}  ");
        }
        out += line.trim_end();
        out.push('\n');
    }
    let _ = writeln!(out, "\nserver: {}", mib(&status["memoryBytes"]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn obs_1_the_table_has_a_line_for_each_app() {
        let status = json!({ "memoryBytes": 20 << 20, "apps": [
            { "name": "shop", "state": "ready", "memoryBytes": 90 << 20, "cpuSeconds": 1.25, "requests": 12, "wakes": 1, "crashes": 0, "lastWakeMs": 420.4 },
            { "name": "a-long-name", "state": "asleep", "memoryBytes": 0, "cpuSeconds": 0, "requests": 0, "wakes": 0, "crashes": 0, "lastWakeMs": null },
        ] });
        let expected = "\
APP          STATE   MEMORY  CPU    REQUESTS  WAKES  LAST WAKE  CRASHES
shop         ready   90 MiB  1.2 s  12        1      420 ms     0
a-long-name  asleep  0 MiB   0.0 s  0         0      -          0

server: 20 MiB
";
        assert_eq!(table(&status), expected);
    }
}
