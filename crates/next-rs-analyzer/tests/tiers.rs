//! CMP-1: which tier each route can use, and why not a higher one.
//!
//! `rendering` must equal what a real `next build` of the fixture decides
//! (`expected.rendering.json`, written by `scripts/oracle.sh regen`). Tiers are next-rs's own
//! concept, so their expectations are by hand, from docs/prd.md "Execution tiers", "Compiled
//! renderer" and "Native routes".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use next_rs_analyzer::{Rendering, Report, RouteReport, Tier, analyze};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analyze/tiers")
}

fn report() -> Report {
    analyze(&fixture()).expect("the fixture is analyzed")
}

fn route<'a>(report: &'a Report, name: &str) -> &'a RouteReport {
    report
        .routes
        .iter()
        .find(|r| r.route == name)
        .unwrap_or_else(|| panic!("{name} is in the report"))
}

#[derive(serde::Deserialize)]
struct Golden {
    rendering: BTreeMap<String, Rendering>,
}

#[test]
fn cmp_1_rendering_equals_next_build() {
    let golden = std::fs::read_to_string(fixture().join("expected.rendering.json"))
        .expect("golden; run scripts/oracle.sh regen");
    let golden: Golden = serde_json::from_str(&golden).expect("golden parses");
    let actual: BTreeMap<String, Rendering> = report()
        .routes
        .into_iter()
        .map(|r| (r.route, r.rendering))
        .collect();
    assert_eq!(actual, golden.rendering);
}

#[test]
fn cmp_1_each_route_gets_its_highest_tier() {
    let report = report();
    for (name, tier) in [
        // Server components that only format data; hooks from the PRD list; effects do not run.
        ("/", Tier::Native),
        ("/blog/[slug]", Tier::Native),
        ("/dash", Tier::Native),
        ("/api/json", Tier::Native),
        // An npm package cannot be native, but mixes into the compiled renderer.
        ("/ids", Tier::Compiled),
        // A class component is ordinary React; the page around it still compiles.
        ("/chart", Tier::Compiled),
        // Edge output, and a handler that needs node:fs.
        ("/edge", Tier::Original),
        ("/api/file", Tier::Original),
    ] {
        assert_eq!(route(&report, name).tier, tier, "{name}");
    }
}

#[test]
fn cmp_1_every_rejection_has_a_reason_with_a_place() {
    let report = report();
    for r in &report.routes {
        assert_eq!(
            r.tier < Tier::Native,
            !r.not_native.is_empty(),
            "{}",
            r.route
        );
        assert_eq!(
            r.tier < Tier::Compiled,
            !r.not_compiled.is_empty(),
            "{}",
            r.route
        );
    }
    let reason = &route(&report, "/ids").not_native[0];
    assert_eq!(reason.message, "imports the npm package `nanoid`");
    assert_eq!((reason.file.as_str(), reason.line), ("app/ids/page.jsx", 1));

    let reason = &route(&report, "/chart").not_native[0];
    assert_eq!(reason.message, "`Chart` is a class component");
    assert_eq!(
        (reason.file.as_str(), reason.line),
        ("components/chart.jsx", 5)
    );

    let reason = &route(&report, "/api/file").not_native[0];
    assert_eq!(
        reason.message,
        "imports the Node.js module `node:fs/promises`"
    );
}

#[test]
fn cmp_1_counts_compiled_and_ordinary_components() {
    let report = report();
    // ChartPage and RootLayout compile, Chart does not.
    let chart = route(&report, "/chart");
    assert_eq!(
        (chart.components.compiled, chart.components.ordinary),
        (2, 1)
    );
}

/// Code the analyzer cannot see (generated files, MDX) stays ordinary React in the mixed renderer
/// (docs/prd.md "Compiled renderer", step 4). It rules out only tier 3.
#[test]
fn cmp_1_unreadable_code_blocks_native_but_not_the_mixed_renderer() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unreadable-code");
    std::fs::create_dir_all(dir.join("app")).expect("temp dir");
    std::fs::write(dir.join("app/note.mdx"), "# Note").expect("write");
    std::fs::write(
        dir.join("app/page.jsx"),
        "import { db } from './generated/client';\nimport Note from './note.mdx';\n\
         export default function Page() { return <p>{db.name}<Note /></p>; }",
    )
    .expect("write");
    let report = analyze(&dir).expect("analyzed");
    let page = route(&report, "/");
    assert_eq!(page.tier, Tier::Compiled);
    let messages: Vec<&str> = page.not_native.iter().map(|r| r.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "is MDX, which the analyzer does not read",
            "imports `./generated/client`, which is missing"
        ]
    );
}
