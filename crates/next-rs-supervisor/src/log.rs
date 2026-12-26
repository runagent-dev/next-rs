//! The log of the server: standard error, and standard output for what a user waits for.
//!
//! `eprintln!` panics when nobody reads the output any more, for example after a log collector
//! restarted. A server must not stop for that, so a line that cannot be written is lost.

use std::fmt;
use std::io::Write as _;
use std::sync::Arc;

tokio::task_local! {
    /// The app that a task works for, when the server has more than one.
    static APP: Arc<str>;
}

/// Runs `work`, whose lines name `app`. An empty name adds nothing. A task that `work` spawns needs
/// its own call.
pub async fn of<T>(app: Arc<str>, work: impl Future<Output = T>) -> T {
    APP.scope(app, work).await
}

/// The app of this task, for one that it spawns.
#[must_use]
pub fn app() -> Arc<str> {
    APP.try_with(Arc::clone).unwrap_or_default()
}

/// What stands before a line of `app`.
pub(crate) fn label(app: &str) -> String {
    if app.is_empty() {
        String::new()
    } else {
        format!("[{app}] ")
    }
}

/// Writes one line about something that went wrong.
pub fn error(line: fmt::Arguments<'_>) {
    let label = label(&app());
    let _ = writeln!(std::io::stderr().lock(), "next-rs: {label}{line}");
}

/// Writes one line of normal output.
pub fn info(line: fmt::Arguments<'_>) {
    let label = label(&app());
    let _ = writeln!(std::io::stdout().lock(), "next-rs: {label}{line}");
}
