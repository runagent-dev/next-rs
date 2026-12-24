//! CMP-1: route discovery must equal the pinned Next.js oracle.
//!
//! Each fixture in `fixtures/routes/<case>/` has a golden `expected.routes.json`, written by
//! `scripts/oracle.sh regen` from Next.js's own `discoverRoutes`. Never edit a golden by hand.

use std::path::{Path, PathBuf};

use next_rs_analyzer::{Routes, discover_routes};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/routes")
}

fn check(case: &str) {
    let dir = fixtures_dir().join(case);
    let golden = std::fs::read_to_string(dir.join("expected.routes.json"))
        .unwrap_or_else(|e| panic!("{case}: no golden ({e}); run scripts/oracle.sh regen"));
    let golden: serde_json::Value = serde_json::from_str(&golden).expect("golden parses");
    let actual = discover_routes(&dir);
    // A project that `next build` refuses: we refuse it too, with Next's message.
    if let Some(message) = golden.get("error").and_then(serde_json::Value::as_str) {
        let err = actual.expect_err("the oracle refuses this project, so must we");
        assert_eq!(err.to_string(), message, "{case}: error message");
        return;
    }
    let expected: Routes = serde_json::from_value(golden).expect("golden has app and pages");
    assert_eq!(
        actual.expect("discovery runs"),
        expected,
        "{case}: differs from the Next.js oracle (left: ours, right: oracle)"
    );
}

/// The cases below, one test each. A fixture without a test here fails
/// `cmp_1_every_fixture_has_a_test`.
const CASES: &[&str] = &[
    "app-basic",
    "app-conventions",
    "no-dirs",
    "pages-basic",
    "split-dirs",
    "src-mixed",
];

#[test]
fn cmp_1_routes_app_basic() {
    check("app-basic");
}

#[test]
fn cmp_1_routes_app_conventions() {
    check("app-conventions");
}

#[test]
fn cmp_1_routes_no_dirs_is_refused() {
    check("no-dirs");
}

#[test]
fn cmp_1_routes_split_dirs_is_refused() {
    check("split-dirs");
}

#[test]
fn cmp_1_routes_pages_basic() {
    check("pages-basic");
}

#[test]
fn cmp_1_routes_src_mixed() {
    check("src-mixed");
}

#[test]
fn cmp_1_every_fixture_has_a_test() {
    let mut on_disk: Vec<String> = std::fs::read_dir(fixtures_dir())
        .expect("fixtures/routes exists")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    assert_eq!(
        on_disk, CASES,
        "add a test for each new fixture in fixtures/routes"
    );
}
