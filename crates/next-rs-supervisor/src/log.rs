//! The log of the server: standard error, and standard output for what a user waits for.
//!
//! `eprintln!` panics when nobody reads the output any more, for example after a log collector
//! restarted. A server must not stop for that, so a line that cannot be written is lost.

use std::fmt;
use std::io::Write as _;

/// Writes one line about something that went wrong.
pub fn error(line: fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr().lock(), "next-rs: {line}");
}

/// Writes one line of normal output.
pub fn info(line: fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stdout().lock(), "next-rs: {line}");
}
