# Testing

next-rs claims to behave like Next.js 16.5.3, so most expected values come from Next.js itself.
Next.js is the **oracle**: a pinned copy that we run to produce the answer we must match. This
follows tsc-rs (pingdotgg/ts-rust), which checks every change against a pinned TypeScript-Go.

## Layers

The PRD's five layers ("Compatibility and testing"), and where each one stands:

| Layer | What | Runs in | Status |
| --- | --- | --- | --- |
| 1. Unit and golden tests | Rust `cargo test`, script `node --test`, goldens from the oracle | `verify.sh`, every push | **Running** |
| 2. Official deployment suite | Next.js `v16.5.3` tests with `NEXT_TEST_MODE=deploy` | Nightly | Phase 0 task |
| 3. Comparison tests | The same requests to `next start` and next-rs; compare status, headers, body, cookies, cache | PRs (subset), nightly | Phase 1, when a host exists |
| 4. Browser tests | Playwright: navigation, hydration, prefetch, Server Actions | Nightly | Phase 1 |
| 5. Real apps | 20 open-source apps plus library fixtures | Nightly | Phase 0 (analyzer scan), Phase 4 |

## Golden tests

A golden test compares our output with a committed file that the oracle wrote.

```text
fixtures/routes/<case>/            a small Next.js project tree
fixtures/routes/<case>/expected.routes.json   written by scripts/oracle.sh regen
compat/oracle/discover-routes.mjs  calls next/dist/build/route-discovery (same code as next build)
crates/next-rs-analyzer/tests/route_discovery_oracle.rs   one test per case
```

- `cargo test` reads only the goldens, so it needs no Node and stays fast.
- `scripts/oracle.sh check` (part of `verify.sh`, and required in CI) runs the oracle again and fails
  if any golden is stale. A golden therefore cannot drift away from Next.js.
- A test (`cmp_1_every_fixture_has_a_test`) fails when a fixture has no test, so no case is skipped
  silently.
- Cases where Next.js refuses a project (`no-dirs`, `split-dirs`) are goldens too: we must refuse
  them with the same message.

To add a case: create `fixtures/routes/<case>/`, run `scripts/oracle.sh regen`, read the new golden,
add the test and the name to `CASES`, and watch it fail before you change any code.

### What the first goldens taught us

The oracle found behavior that a hand-written test would likely have got wrong:

- `app/%5Funderscore/page.tsx` is the route `/_underscore`, while `app/_components/` is private.
- An intercepting segment such as `(.)photo` stays in the route; only `(group)` segments go.
- `pages/api/index.ts` is not reported by route discovery at all, because `/api` matches Next's
  reserved-page pattern.
- A `src/pages` beside a root `app/` is an error, not a mixed project.

### Known limits of this oracle

`discoverRoutes` is one step of `next build`, not the full build. Later steps (the routes manifest,
the adapter outputs) can still add, drop or rename routes. When the adapter exists (Phase 1), a
second oracle compares against the outputs of a real `next build`.

## Requirement traceability

Each test names the PRD requirement it covers (`cmp_1_...`, `'RTE-1 ...'`).
`node scripts/reqs.mjs coverage` lists requirements and their test counts, and `check` (in
`verify.sh`) fails when a test names an ID the PRD does not have. A requirement without tests is
not done, whatever its code says.

## Regressions: passing tests stay passing

From tsc-rs's "protected set": once a test passes, it must keep passing, by name. For layer 1 this
is simple, because everything must pass. Layers 2 to 5 will have many failures at first (the
official suite will start mostly red). When the first of them lands, it gets a committed list of
passing test names, and a check that fails when a listed test stops passing. The list only grows,
and every skip goes in `compat/skips.toml` with an ID, a reason, an owner and an issue (PRD
"Rules").
