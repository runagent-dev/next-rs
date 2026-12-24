//! CMP-1: `next-rs analyze <dir>` shows the tier and the reason for each route.

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_next-rs"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures"))
        .args(args)
        .output()
        .expect("next-rs runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("UTF-8")
}

#[test]
fn cmp_1_analyze_prints_each_route_with_reasons_and_a_summary() {
    let out = run(&["analyze", "analyze/tiers"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("tier 2  dynamic  /ids"), "{text}");
    assert!(
        text.contains("not tier 3: app/ids/page.jsx:1 imports the npm package `nanoid`"),
        "{text}"
    );
    assert!(
        text.contains(
            "9 dynamic routes (7 pages, 2 handlers)\n\
             tier 3: 6 of 9 routes (67%)\n\
             tier 2 or 3: 6 of 7 pages (86%)"
        ),
        "{text}"
    );
}

#[test]
fn cmp_1_analyze_json_is_the_report_with_its_summary() {
    let out = run(&["analyze", "analyze/tiers", "--json"]);
    assert!(out.status.success());
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(json["routes"].as_array().map(Vec::len), Some(13));
    assert_eq!(json["summary"]["dynamic"], 9);
    assert_eq!(json["summary"]["dynamic_native"], 6);
    assert_eq!(json["summary"]["dynamic_pages"], 7);
    assert_eq!(json["summary"]["dynamic_pages_compiled_or_native"], 6);
}

#[test]
fn cmp_1_analyze_fails_with_what_and_what_next() {
    let out = run(&["analyze", "routes/no-dirs"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8(out.stderr).expect("UTF-8");
    assert!(err.contains("cannot analyze routes/no-dirs"), "{err}");
    assert!(
        err.contains("Couldn't find any `pages` or `app` directory"),
        "{err}"
    );
    assert_eq!(run(&["analyze"]).status.code(), Some(2));
    assert_eq!(run(&["frobnicate"]).status.code(), Some(2));
}
