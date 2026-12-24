//! The `next-rs` command. Phase 0 has `analyze`; the other commands of docs/prd.md "CLI and
//! configuration" come with their phases.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

use next_rs_analyzer::{Rendering, Report, RouteKind, RouteReport, Tier, analyze};

const USAGE: &str = "\
usage: next-rs analyze <dir> [--json]

Shows, for each route of the Next.js project in <dir>, the highest execution tier its code allows
and why it cannot use a higher one. It reads the source; it does not build or run the app.
  tier 1  original Next.js and React in a worker
  tier 2  compiled renderer in a worker
  tier 3  native code, no JavaScript engine
Static routes are served as files (tier 0) whatever their tier; the tier matters for dynamic ones.";

/// The counts behind the Phase 0 decision (docs/prd.md, "Phase 0"). Tier 2 is a renderer, so its
/// share is of dynamic pages; handlers render nothing.
struct Summary {
    dynamic: usize,
    native: usize,
    pages: usize,
    pages_compiled_or_native: usize,
}

impl Summary {
    fn of(report: &Report) -> Self {
        let count = |wanted: fn(&RouteReport) -> bool| {
            report
                .routes
                .iter()
                .filter(|r| r.rendering == Rendering::Dynamic && wanted(r))
                .count()
        };
        Self {
            dynamic: count(|_| true),
            native: count(|r| r.tier == Tier::Native),
            pages: count(|r| r.kind == RouteKind::Page),
            pages_compiled_or_native: count(|r| {
                r.kind == RouteKind::Page && r.tier >= Tier::Compiled
            }),
        }
    }
}

/// `part` of `whole`, rounded to the nearest whole percent.
fn percent(part: usize, whole: usize) -> usize {
    (part * 200 + whole).checked_div(whole * 2).unwrap_or(0)
}

fn text(report: &Report) -> String {
    let mut out = String::new();
    // Writing to a String cannot fail.
    for r in &report.routes {
        // Why not the next tier up. Tier 2 renders pages, so a handler can only aim for tier 3.
        let (tier, above, reasons) = match r.tier {
            Tier::Original if r.kind == RouteKind::Page => (1, 2, &r.not_compiled),
            Tier::Original => (1, 3, &r.not_native),
            Tier::Compiled => (2, 3, &r.not_native),
            Tier::Native => (3, 3, &r.not_native),
        };
        let rendering = match r.rendering {
            Rendering::Static => "static ",
            Rendering::Dynamic => "dynamic",
        };
        let _ = writeln!(out, "tier {tier}  {rendering}  {}", r.route);
        for reason in reasons {
            let place = if reason.line == 0 {
                reason.file.clone()
            } else {
                format!("{}:{}", reason.file, reason.line)
            };
            let _ = writeln!(out, "    not tier {above}: {place} {}", reason.message);
        }
    }
    let s = Summary::of(report);
    let _ = writeln!(
        out,
        "\n{} dynamic routes ({} pages, {} handlers)\n\
         tier 3: {} of {} routes ({}%)\n\
         tier 2 or 3: {} of {} pages ({}%)",
        s.dynamic,
        s.pages,
        s.dynamic - s.pages,
        s.native,
        s.dynamic,
        percent(s.native, s.dynamic),
        s.pages_compiled_or_native,
        s.pages,
        percent(s.pages_compiled_or_native, s.pages),
    );
    out
}

fn json(report: &Report) -> serde_json::Result<String> {
    let s = Summary::of(report);
    serde_json::to_string_pretty(&serde_json::json!({
        "summary": {
            "routes": report.routes.len(),
            "dynamic": s.dynamic,
            "dynamic_native": s.native,
            "dynamic_pages": s.pages,
            "dynamic_pages_compiled_or_native": s.pages_compiled_or_native,
        },
        "routes": report.routes,
    }))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (dir, as_json) = match args.as_slice() {
        [] | ["help" | "-h" | "--help"] | [_, "-h" | "--help"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        ["analyze", "--json", dir] | ["analyze", dir, "--json"] => (*dir, true),
        ["analyze", dir] if !dir.starts_with('-') => (*dir, false),
        _ => {
            eprintln!("next-rs: unknown command or arguments\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let report = match analyze(Path::new(dir)) {
        Ok(report) => report,
        Err(e) => {
            eprintln!(
                "next-rs: cannot analyze {dir}: {e}. Give the folder that holds the app's package.json."
            );
            return ExitCode::FAILURE;
        }
    };
    let out = if as_json {
        match json(&report) {
            Ok(out) => out + "\n",
            Err(e) => {
                eprintln!("next-rs: cannot write the report: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        text(&report)
    };
    // A closed pipe (`| head`) is not an error of ours.
    let _ = std::io::stdout().write_all(out.as_bytes());
    ExitCode::SUCCESS
}
