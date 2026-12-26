# Testing

next-rs claims to behave like Next.js 16.5.3, so most expected values come from Next.js itself.
Next.js is the **oracle**: a pinned copy that we run to produce the answer we must match. This
follows tsc-rs (pingdotgg/ts-rust), which checks every change against a pinned TypeScript-Go.

## Layers

The PRD's five layers ("Compatibility and testing"), and where each one stands:

| Layer | What | Runs in | Status |
| --- | --- | --- | --- |
| 1. Unit and golden tests | Rust `cargo test`, script `node --test`, goldens from the oracle | `verify.sh`, every push | **Running** |
| 2. Official deployment suite | Next.js `v16.5.3` tests with `NEXT_TEST_MODE=deploy` | `scripts/suite.sh`, nightly | **Running**: targets `next-start` (the baseline) and `next-rs` |
| 3. Comparison tests | `compat/server`: the same requests to `next start` and next-rs on one build; compare status, headers and body. Each allowed difference is listed in `compare.mjs` with its reason | `verify.sh`, every push | **Running** |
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

### Known limits of the comparison

Both servers of `compat/server` run the output of `next-rs build`, which names an adapter. A handler of Next.js then
answers 404 for a path that a page does not allow (`dynamicParams = false`). Without an adapter, `next start` goes on to
the `fallback` rewrites, as next-rs does (`adapterPath` in `app-page-runtime` and `pages-handler`).

## Requirement traceability

Each test names the PRD requirement it covers (`cmp_1_...`, `'RTE-1 ...'`).
`node scripts/reqs.mjs coverage` lists requirements and their test counts, and `check` (in
`verify.sh`) fails when a test names an ID the PRD does not have. A requirement without tests is
not done, whatever its code says.

## The official suite (layer 2)

`scripts/suite.sh` runs Next.js's own e2e tests in deploy mode, the way the
[Testing Adapters](https://nextjs.org/docs/app/api-reference/adapters/testing-adapters) page
describes. The harness creates each test app, then calls a **target**'s three scripts:

```text
compat/targets/<target>/deploy.sh    install + build + start; print only the URL on stdout
compat/targets/<target>/logs.sh      BUILD_ID / DEPLOYMENT_ID / NEXT_SUPPORTS_IMMUTABLE_ASSETS first, then logs
compat/targets/<target>/cleanup.sh   stop what deploy started
```

- **`next-start`** is plain `next build` + `next start`. The PRD asks for this run first: its
  failures are the baseline, so they are never blamed on next-rs.
- **`next-rs`** is `next-rs build` + `next-rs start` (the binary in `NEXT_RS_BIN`). The two runs
  compare test by test.
- **`next-rs-bun`** is `next-rs` with the worker on Bun. Its results never count for Node.
- `compat/targets/targets.test.mjs` checks each target against the contract on a tiny app
  (`NEXT_RS_SLOW_TESTS=1`). It caught a real hang: a server started in the background kept the
  URL pipe open, so the harness would have waited forever.

```sh
scripts/suite.sh setup                                    # once: checkout at the pin, build, Chromium
scripts/suite.sh run next-start test/e2e/app-dir/dynamic/dynamic.test.ts   # some suites
scripts/suite.sh run next-start --group 1/16 --concurrency 4              # one shard of the whole suite
```

A run goes to `target/suite/<target>/<time>/`: `meta.txt` (versions, host, arguments),
`run.log`, `raw/*.results.json` (Jest JSON), `tests.json` (one record per test) and
`summary.json`. The filter `test/deploy-tests-manifest.json` applies, as the docs require.
A test file that ran and left no results fails the run (`INCOMPLETE`). Until 25 December 2026, 71 files
were lost that way in each run, the baseline too: the runner of Next.js cleans the folder of a failed
test before a retry, and `scripts/suite-bin/git` now keeps the results.

Chromium needs system libraries. With sudo, run `sudo pnpm playwright install-deps chromium` in the
checkout. Without it, `setup` extracts the missing libraries from Ubuntu `.deb` files into
`~/.cache/next-rs/syslibs`. That copy has no system fonts, so screenshot tests can differ;
`meta.txt` records it.

## The worker on Bun

`verify.sh` runs `compat/server` twice: with the worker on Node, then on the Bun that `compat/bun` pins
(RUN-1). For one file: `NEXT_RS_RUNTIME=$PWD/compat/bun/node_modules/.bin/bun node --test
compat/server/cache.test.mjs`. `next start` runs on Node in both, because it is the reference.

`next start` on Bun 1.5.0 shares these differences, so they come from Bun and not from our worker.
`allowBun` in `compare.mjs` and the tests list them:

- **`new Response('text')` has no `content-type`.** On Node it is `text/plain;charset=UTF-8`. Without it a
  browser guesses, and can take text of a user for HTML. An app on Bun should name the type itself.
- **A native package compiled for Node's own ABI (`node.h`) does not load**: Bun 1.5.0 has the ABI of
  another Node (147, and Node 22 has 127).
- A `'use cache'` function with a `Uint8Array` or `File` argument throws.
- A request with more than about 200 headers gets 431.
- `Response.json()` says `application/json;charset=utf-8`.
- What `unstable_cache` stored in the build is not found, because its key has the source text of the
  function and Bun formats that in its own way. The function runs once more.
- The parts of a page that streams come in another order. All of them arrive.

The output of `next-rs build` has the files that Node loads. A package with other files for Bun, such as
`react-dom/server`, uses those for Node there too (`withoutBun` in the adapter).

Bun has no limit for its heap. So the memory profiles `compact` and `balanced` (RUN-3) and the restart with a
larger heap (RUN-4) work only on Node, and `next-rs start` says so. Benchmarks:
[bench/results/phase1-bun.md](../bench/results/phase1-bun.md).

## Benchmarks

`bench/run.mjs` compares `next start` with next-rs under each memory profile (RUN-3), as the PRD's
"Benchmark method" says: `node bench/run.mjs run`, about 50 minutes for all apps and five runs, or
`--apps dashboard --runs 1` for a first look. `bench/apps` holds the five apps, and `bench.json` in
each names the paths that get the load. The raw results and the report of the runs that count are in
`bench/results`.

- The servers get two cores, and the load comes from the other cores of the same machine. The PRD
  wants two machines, so compare the systems with each other and do not quote absolute numbers.
- Run it on a machine that does nothing else. The report shows the load average.
- Publish the cases where next-rs loses.

## Regressions: passing tests stay passing

This is the "protected set" from tsc-rs. Once a test passes, it must keep passing, by name, and new
passes never make up for lost ones.

- `compat/protected/<target>.json` lists `"<suite> > <test name>"` for each protected test.
- `scripts/suite.sh run` ends with `scripts/protected.mjs check`. It fails when a protected test
  failed (**lost**) or did not run (**missing**). A run of only some suites checks only those
  suites.
- `node scripts/protected.mjs accept <target> <run-dir>` adds a run's passes. It never removes an
  entry. Removing one, for example after an upstream rename at a pin bump, is a hand edit with the
  reason in the commit, and it gets reviewed.
- Every skip goes in `compat/skips.toml` with an ID, a reason, an owner and an issue (PRD "Rules").

### In CI

`.github/workflows/suite.yml` builds the pinned Next.js once (cached by commit) and runs the suite
in 18 shards at the same time, then merges the results and checks the protected set.

- **Whole suite:** nightly, by hand, or `git push origin HEAD:suite/<name>` for any commit.
- **Pull requests** that touch the server or the suite run `compat/subset.txt`.
- The target is `next-rs`. For the baseline again: `gh workflow run suite.yml -f target=next-start`.
- The merged run is the `merged` artifact. To protect its passes:
  `gh run download <id> -n merged -D <dir>`, then `node scripts/protected.mjs accept <target> <dir>`.
