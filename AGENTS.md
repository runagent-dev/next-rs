# Working on next-rs

These rules apply to people and coding agents alike. The product requirements are in
[docs/prd.md](docs/prd.md); its "Instructions for the coding agent" section still applies and wins
where the two differ. How we test is in [docs/testing.md](docs/testing.md).

## Before you start

- Run `scripts/setup.sh` once. It checks Rust, a C toolchain and Node 22+, installs the pinned
  Next.js oracle (`compat/oracle`) and the git hooks.
- Work in the current phase only (PRD "Phases"). Do not create crates or packages for a later phase.
- Read the Next.js 16.5.3 source before you implement a behavior. The oracle's
  `compat/oracle/node_modules/next/dist` is that exact version. Name the Next.js function you
  follow in a comment (see `crates/next-rs-analyzer/src/lib.rs`).

## The loop: red, green, refactor

1. **Red.** Write the test first and watch it fail for the right reason. Put the requirement ID in
   the test name: Rust `fn rte_1_matches_optional_catch_all`, JS `test('RTE-1 matches ...')`.
2. **Expected values come from the oracle, not from memory.** When Next.js can produce the answer,
   add a fixture and generate the golden with `scripts/oracle.sh regen`. Never edit a golden by
   hand. When it cannot, write the expectation by hand and cite the Next.js source or docs that
   justify it.
3. **Green.** Make the smallest change that passes.
4. **Refactor** with the tests green. Then run `scripts/verify.sh`.
5. **Commit** the test and the code together. The message names the requirement ID (`CMP-1`).
   The `commit-msg` hook enforces both. A commit that really has no test or no requirement says why
   in a trailer: `No-Test: <reason>` or `No-Requirement: <reason>`.

## Commands

Every tool lives in `scripts/` and prints its usage with `help`.

| Command | What it does |
| --- | --- |
| `scripts/verify.sh` | The one gate: fmt, clippy, cargo test, script tests, requirement IDs, goldens. CI and pre-push run exactly this. Ends with `verify: DONE` or `verify: FAIL <step>` |
| `cargo test -p <crate> <filter>` | The inner loop |
| `scripts/oracle.sh regen` / `check` | Write or check goldens against the pinned Next.js |
| `cargo run -p next-rs-cli -- build <app>`, then `start <app>/.next-rs` | Build and serve an app |
| `next-rs serve -c next-rs.toml`, then `next-rs status` | Serve many builds by host name, and see what each uses. `serve --help` shows the file |
| `next-rs purge <app> --path <path>` or `--tag <tag>` | Make pages of a running app new |
| `next-rs cache explain <url>` | What the next visit gets from the cache of a running app, and why |
| `cargo build && node --test compat/server/*.test.mjs` | Compare the server with `next start` |
| `cargo run -p next-rs-cli -- analyze <dir>` | The tier each route of an app can use, with reasons |
| `node scripts/scan.mjs run` | The same for the real apps in `compat/real-apps.json` |
| `node scripts/reqs.mjs coverage` | Which PRD requirements have tests |
| `node scripts/audit.mjs check` | Known vulnerabilities in our crates and npm packages (needs the network; CI runs it) |
| `npm test` | The tests of the scripts themselves |
| `scripts/suite.sh setup` / `run <target> [suites]` | The official Next.js suite (docs/testing.md) |
| `node bench/run.mjs run` | Benchmarks against `next start`, with memory and latency |
| `node bench/many.mjs run` | 20 apps on one server against 20 times `next start`: memory and the time to wake |
| `node scripts/protected.mjs check` / `accept` | The protected set: passing tests stay passing |

## Rules

- **Never weaken a test to turn the build green**: no edited goldens, no raised limits, no new
  skips, no `#[ignore]` without an issue. If the oracle and a requirement disagree, stop and ask
  (PRD "Stop and ask a human").
- **Passing tests stay passing.** A change that makes a passing test fail is a regression, even if
  it adds more passes elsewhere. New passes never pay for lost ones.
- **Pins change alone.** `compat/upstream.json` and `compat/oracle/package.json` change in a commit
  of their own, with `scripts/oracle.sh regen` and its diff reviewed.
- **Lints.** The workspace denies `unsafe_code` and warns on clippy `pedantic`; `verify.sh` turns
  warnings into errors. An `#[allow]` needs a comment that says why.
- **Toolchain.** `rust-toolchain.toml` pins Rust. Bump it in a commit of its own.
- **Tools** go in `scripts/`, never in `/tmp`. Each prints its usage with `help`, and logic worth
  testing goes in `scripts/lib/*.mjs` with a `*.test.mjs` beside it.
- **Results.** Never report a test or benchmark result you did not run. Link the raw output.
- **Decisions** that are hard to reverse get a record in `docs/decisions/`.
