# PRD: Rust host for Next.js apps

Dec 23, 2026 · @Sawradip

## Summary

next-rs runs existing Next.js apps with far less server memory and CPU. It starts as a drop-in Rust replacement for `next start`, then gradually takes over the work that Node and React do today.

**Problem.** Self-hosting usually means one always-on Node process per app. Rendering is also expensive: in our first test, the Next.js and React runtime plus garbage collection used about 79% of the CPU on a heavy page. The app’s own code used about 1.4%.

**Approach.** Each phase ships something useful and keeps the previous one as a fallback:

1. **Host:** Rust handles routing, files, caching and images.
2. **Sleep:** idle apps stop their JavaScript process.
3. **Compile:** React components become direct HTML-writing code.
4. **Native:** eligible routes run without a JavaScript engine.

**Promise to developers.** Existing projects and libraries keep working. Anything next-rs cannot speed up safely runs on the original React and Next.js code.

**Success**

| Release | Result |
| --- | --- |
| 1.0 | 20 apps, 2 active, use at most half the memory of 20 `next start` processes |
| 1.0 | Every non-skipped Next.js 16.5.3 deployment test passes on Node, and all skips are published |
| 1.x | Render-heavy pages use at most half the CPU per request |
| 2.0 | Eligible routes run with no Node or Bun process |

### First measurements

These come from one 200-product page on a 2-core Linux VM, measured on 23 December 2026. They justify the experiments but do not prove the results for real apps.

| Test | Result |
| --- | --- |
| React `renderToString` on Node | 2.05–2.10 ms per render |
| Hand-written compiled JavaScript, same HTML | 0.37–0.50 ms per render |
| Hand-written Rust, same HTML | 0.07 ms per render |
| Next.js on Node, default settings | 314 MB after load |
| Next.js on Node, 128 MB heap and 8 MB semi-space | 170 MB after load, about 34% more CPU |
| Next.js on Bun | 263 MB after load, 136 MB 15 seconds later |

The hand-written versions did not produce the React Server Components (RSC) payload, so a real compiler will gain less.

## Scope

### Users

- **First:** agencies and indie developers hosting many Next.js apps on a few servers. They benefit from Phase 2.
- **Second:** teams running many previews and internal tools.
- **Third:** teams with one busy app. They benefit from Phase 3, and most from Phase 6.

### In scope

- Next.js 16.5.x, pinned to tag `v16.5.3`, built with Turbopack
- App Router and Pages Router
- Node and Bun as app runtimes
- Linux x64 and arm64, on a single server
- Apps owned by one trusted team

### Out of scope

- Replacing `next dev`, Turbopack or hot reload
- Reimplementing Node or Bun
- Next.js 15 and older, and webpack builds
- Hosting code from untrusted customers
- Multi-server clusters, a hosted dashboard and billing
- Experimental Go routes (`route.go`, `proxy.go`)

### Fixed decisions

| ID | Decision | Reason |
| --- | --- | --- |
| D1 | Integrate through the official Adapter API | It is a public interface that exposes handlers, prerenders and routing |
| D2 | Run app JavaScript in separate processes | One app’s crash or leak cannot take down another |
| D3 | Node is the default runtime; Bun is chosen per app | Node is the reference; Bun still fails some tests |
| D4 | Do not rebuild a JavaScript runtime | Bare Node used 31 MB of the 314 MB measured, so the gain is small |
| D5 | Choose the execution tier per route, at build time | Behavior stays predictable, and one hard route does not block the others |
| D6 | Original React and Next.js always remain available | This is what keeps every existing project working |
| D7 | Treat TypeScript types as hints, never as proof | Types can be wrong at runtime |
| D8 | TLS stays with the existing reverse proxy | Coolify, Traefik, Caddy and Nginx already handle it |

Changing a fixed decision needs human approval.

## Architecture

One Rust process receives every request, answers static and cached ones itself, and starts a worker only when app JavaScript must run.

```text
Reverse proxy (TLS)
  -> next-rs host (one Rust process)
       Router            host name to app; rewrites, redirects, headers
       Native responder  static files, cached pages, optimized images
                         <-> Cache store (bodies on disk, SQLite index, memory cache)
       Supervisor        wake, sleep, scale, restart, limits
                         -> App workers over Unix sockets
                            (Node or Bun, one group per app, stopped when idle)
Workers send cache updates through the host, never directly to the store.
```

### Execution tiers

The build assigns each route the highest tier it qualifies for. Tiers 2 and 3 arrive in later phases.

| Tier | How the route runs | Arrives | JavaScript engine |
| --- | --- | --- | --- |
| 0 | Rust serves a static file or cached page | Phase 1 | None |
| 1 | Original Next.js and React in a worker | Phase 1 | Node or Bun |
| 2 | Compiled renderer in a worker | Phase 6 | Node or Bun |
| 3 | Native code in a separate process | Phase 7 | None |

An app saves CPU route by route. It saves the engine’s memory only while none of its active routes need tier 1 or 2.

### Components

1. **Adapter** (TypeScript package): runs during `next build` through `NEXT_ADAPTER_PATH`. It writes a versioned `next-rs-manifest.json` plus the traced files each output needs.
2. **Host** (Rust, Tokio and Hyper/Axum): listens for HTTP, routes requests, serves files and owns the cache.
3. **Supervisor** (Rust module): starts, scales, monitors, limits and stops worker processes.
4. **Worker** (small JavaScript program for Node and Bun): loads the built handlers and calls Next.js’s documented `handler(req, res, ctx)` interface.
5. **Cache store**: content-addressed bodies on disk, SQLite metadata and a size-limited memory cache.
6. **Analyzer** (Rust, using Oxc): decides which routes qualify for tiers 2 and 3, and explains why others do not.
7. **Compiler and renderer**: turn eligible components into tier 2 or tier 3 code.
8. **CLI**: builds, checks, runs and inspects apps.

### Request flow

1. Match the `Host` header to an app. Unknown hosts return 404.
2. Remove internal headers sent by the client (see SEC-2).
3. Apply routing in the exact order Next.js uses.
4. If middleware or `proxy.ts` matches, run it in the worker. This wakes a sleeping app, even for a static page.
5. Serve static files, fresh prerenders and optimized images from Rust.
6. Serve a stale but usable prerender immediately, then refresh it through the worker.
7. Send everything else to the worker and stream the response without buffering it.

### App lifecycle

| State | Meaning | Leaves when |
| --- | --- | --- |
| Asleep | No worker process; native responses still work | Dynamic work arrives |
| Starting | Worker is booting; requests wait in a bounded queue | Ready signal, or startup timeout |
| Ready | Worker accepts requests | Idle timeout, deploy, crash or limit |
| Draining | No new requests; active ones finish | Active count is zero, or drain timeout |
| Failed | Repeated crashes; requests get 503 | Backoff ends, or manual restart |

Concurrent requests to a sleeping app must start exactly one worker group. An app is not idle while it has open streams, WebSocket upgrades or unfinished `waitUntil` work.

### Host and worker protocol

- **Requests:** HTTP/1.1 over a Unix domain socket, so Node supplies real `IncomingMessage` and `ServerResponse` objects.
- **Control:** a second Unix socket carrying length-prefixed JSON messages, with a protocol version in the handshake.
- **Messages:** `ready`, `health`, `drain`, `cache.get`, `cache.set`, `cache.revalidateTag`, `waitUntil.start`, `waitUntil.end`, `metrics`.
- **Bodies:** large cache bodies go through temporary files, not JSON.

### Compiled renderer

Server rendering needs only part of React: effects do not run, and there are no clicks or later updates. The compiler uses this to write HTML directly instead of building element trees.

1. **Parse** JSX and TypeScript with Oxc. Read type information from the official TypeScript compiler, with [tsc-rs](https://github.com/pingdotgg/ts-rust) as an optional faster source.
2. **Classify** each component as compiled or ordinary. Start with function components, `useState`, `useReducer`, `useMemo`, `useCallback`, `useContext`, `useRef` and `useId`.
3. **Compile** static markup into ready-made strings and dynamic values into escaped writes, with checks where types could be wrong.
4. **Mix** compiled components with ordinary React elements inside one renderer, so libraries can stay uncompiled.
5. **Produce both outputs:** HTML for the browser and the RSC payload that React uses for hydration and navigation.

**Fallback rule.** Choose tier 1 at build time when a route uses anything unsupported. If a check fails during a request, use a slower path in the same renderer. Never run the page a second time, because that could repeat database writes or API calls.

**Version rule.** The RSC payload and Next.js runtime are internal and can change. Keep all code that depends on them in one package, tested separately for each supported Next.js version.

### Native routes

A native route has no JavaScript engine, so every line it imports must compile. Begin with simple route handlers, then server components that only format data. Compare three ways to build them before choosing: our own Rust output, Vercel’s scriptc and Static Hermes. Run native routes in a process separate from the host, so a crash affects only that app.

## Functional requirements

P0 is needed by the end of Phase 2, P1 by 1.0, and P2 comes later. R marks research requirements for Phases 6 and 7.

### Build and adapter

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| BLD-1 | P0 | Produce a manifest from an unmodified app | A default 16.5.3 app builds without source changes |
| BLD-2 | P0 | Include all traced assets, preserving relative paths | The output runs after the source folder is removed |
| BLD-3 | P0 | Reject unsupported outputs by name | A Go route fails with the route name and reason |
| BLD-4 | P1 | Version the manifest schema | An incompatible host refuses it with an upgrade message |

### Routing and rendering

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| RTE-1 | P0 | Match static, dynamic, catch-all and optional routes | Results equal `@next/routing` on the shared fixture set |
| RTE-2 | P0 | Support App Router pages, RSC, route handlers and Server Actions | Matching official tests pass |
| RTE-3 | P0 | Support Pages Router pages, data routes and API routes | Matching official tests pass |
| RTE-4 | P0 | Stream responses with backpressure | First bytes arrive before a delayed Suspense boundary resolves |
| RTE-5 | P0 | Cancel work when the client disconnects | The request’s abort signal fires in the worker |
| RTE-6 | P1 | Support middleware, `proxy.ts`, rewrites, redirects, headers, i18n, `basePath` and trailing slashes | Matching official tests pass |
| RTE-7 | P1 | Support Partial Prerendering and Cache Components | The resume protocol and matching official tests pass |
| RTE-8 | P1 | Run deprecated Edge outputs | Matching official tests pass |
| RTE-9 | P1 | Support draft mode and custom error pages | Matching official tests pass |

### Caching and images

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| CAC-1 | P0 | Serve immutable assets and complete prerenders from Rust | No worker starts for these requests |
| CAC-2 | P1 | Support timed revalidation with stale-while-revalidate | One refresh runs per key, however many requests arrive |
| CAC-3 | P1 | Support `revalidatePath`, `revalidateTag` and `updateTag` | The next read follows Next.js semantics, including after a restart |
| CAC-4 | P1 | Implement `cacheHandler` and `cacheHandlers` | Fetch cache and `'use cache'` tests pass |
| CAC-5 | P1 | Build cache keys from the manifest’s allowed query and headers | Personalized responses never reach another user |
| CAC-6 | P1 | Limit disk and memory cache size | Eviction keeps both under the configured limits |
| CAC-7 | P1 | Provide `/_next/image` in Rust | Image tests pass and only configured sources are fetched |

### Multi-app lifecycle

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| APP-1 | P0 | Run many apps from one host, selected by host name | 20 apps run without shared state or environment variables |
| APP-2 | P0 | Sleep after a configurable idle time | The worker exits and its memory is released |
| APP-3 | P0 | Wake on dynamic requests | 100 simultaneous requests start one worker group and all succeed |
| APP-4 | P0 | Restart crashed workers with backoff | Other apps see no errors |
| APP-5 | P1 | Apply memory and CPU limits with cgroups v2 | An app over its limit restarts alone |
| APP-6 | P1 | Allow an app to stay always on | It never sleeps, for apps with timers or background work |
| APP-7 | P1 | Deploy without downtime | A load test across a deploy has zero failed requests |
| APP-8 | P1 | Roll back to a retained build | The previous build serves without rebuilding |

### Runtimes and memory

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| RUN-1 | P0 | Use one worker contract for Node and Bun | Both pass the same contract tests |
| RUN-2 | P0 | Select the runtime per app, with Node as default | Changing it needs no source change |
| RUN-3 | P0 | Offer `compact`, `balanced` and `performance` memory profiles | Each profile’s memory and CPU results are published |
| RUN-4 | P0 | Recover when an app needs a larger heap | The worker restarts with a higher limit, within the app’s cap, and logs it |
| RUN-5 | P1 | Recommend Bun only after testing the app | `next-rs check --runtime bun` passes the app’s own tests or a saved set of requests |

### Busy apps

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| BSY-1 | P1 | Scale workers with load, between set limits | A 4-core server uses all cores under load, then scales back |
| BSY-2 | P1 | Render identical shared pages once | 100 simultaneous requests for one shared page cause one render |
| BSY-3 | P1 | Offer opt-in caching of public pages for 1–10 seconds | Requests with cookies or `Authorization`, and responses with `Set-Cookie` or `private`, are never stored |
| BSY-4 | P1 | Recommend routes that could be cached | The report ranks routes by CPU used and explains each suggestion |
| BSY-5 | P1 | Protect the server from overload | Extra requests get 503 with `Retry-After`; active ones finish |

### Compiled renderer

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| CMP-1 | R | Report which routes and components can compile | The report covers 20 real apps and gives a reason for every rejection |
| CMP-2 | R | Match React’s HTML exactly | Byte-identical output, except for a reviewed list of changing values |
| CMP-3 | R | Match the RSC payload | Hydration and client navigation tests pass without warnings |
| CMP-4 | R | Mix compiled and ordinary components | A page using an uncompiled npm component renders correctly |
| CMP-5 | R | Support streaming, Suspense and errors | Output order and error boundaries match React |
| CMP-6 | R | Never run user code twice after a failed check | A test page with a counter records one run |
| CMP-7 | R | Allow the compiler to be disabled per app or route | One setting returns the route to tier 1 |

### Native routes

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| NAT-1 | R | Compile eligible route handlers | They run with no Node, Bun or JavaScript engine process |
| NAT-2 | R | Match JavaScript behavior for numbers, strings, dates and errors | Comparison and fuzz tests against Node pass |
| NAT-3 | R | Isolate native code from the host | A forced crash leaves the host and other apps running |
| NAT-4 | R | Compile eligible server components | HTML and RSC output match tier 1 |
| NAT-5 | R | Fall back at build time | Adding an unsupported import moves the route to a lower tier with a clear message |

### Diagnostics

| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| OBS-1 | P0 | Report state, memory, CPU, requests and wake time per app | Values appear in `next-rs status --json` |
| OBS-2 | P1 | Explain cache results | Output gives hit, miss or stale, with age, tags and reason |
| OBS-3 | P1 | Expose Prometheus metrics and OpenTelemetry traces | A sample request links host and worker spans |
| OBS-4 | P1 | Check an app before migration | `next-rs check` lists blockers, warnings and file locations |
| OBS-5 | P2 | Report cost per route | CPU time and response time are grouped by route |

## CLI and configuration

| Command | Purpose |
| --- | --- |
| `next-rs check <dir>` | Report compatibility problems |
| `next-rs build <dir>` | Run `next build` with the adapter and package the result |
| `next-rs start <build>` | Run one app, as a replacement for `next start` |
| `next-rs serve -c next-rs.toml` | Run many apps |
| `next-rs deploy <app> <build>` | Switch an app to a new build |
| `next-rs rollback <app>` | Return to the previous build |
| `next-rs status [--json]` | Show app state and resource use |
| `next-rs cache explain <url>` | Explain a cache result |

Later commands: `next-rs advise <app>` shows caching suggestions (Phase 3), and `next-rs analyze <dir>` shows the tier and reason for each route (Phase 0 prototype, supported from Phase 6).

Commands exit with a non-zero code on failure. Errors state what failed, why and what to do next.

```toml
[server]
listen = "0.0.0.0:3000"
admin_socket = "/run/next-rs/admin.sock"
data_dir = "/var/lib/next-rs"
trusted_proxies = ["127.0.0.1/32"]

[defaults]
idle_timeout = "10m"
start_timeout = "30s"
drain_timeout = "30s"
runtime = "node"          # or "bun"
memory_profile = "balanced"
min_workers = 1
max_workers = 1
memory_limit = "512MiB"
queue_limit = 256

[cache]
memory_limit = "64MiB"
disk_limit = "5GiB"

[[apps]]
name = "shop"
build = "/srv/builds/shop/current"
hosts = ["shop.example.com"]
env_file = "/etc/next-rs/shop.env"

[[apps]]
name = "worker-heavy"
build = "/srv/builds/worker-heavy/current"
hosts = ["jobs.example.com"]
always_on = true
```

Unknown keys are errors. The defaults above are starting values to tune during Phase 2. Settings for later phases stay unavailable until that phase ships.

## Performance targets

These targets are hypotheses, not measured results. The baseline is the same apps on the same machine under `next start` 16.5.3, with one process per app.

| ID | Measure | Required | Goal |
| --- | --- | --- | --- |
| PERF-1 | Memory: 20 apps, 2 active | ≤ 50% of baseline | ≤ 25% of baseline |
| PERF-2 | Host memory with 20 sleeping apps | ≤ 150 MiB | ≤ 80 MiB |
| PERF-3 | Memory: 1 active app | ≤ 120% of baseline | ≤ 100% of baseline |
| PERF-4 | Static and cached requests per second | ≥ 3× baseline | ≥ 5× baseline |
| PERF-5 | Dynamic requests per second | ≥ 95% of baseline | ≥ 120% of baseline |
| PERF-6 | Extra p95 latency on dynamic requests | ≤ 5 ms | ≤ 2 ms |
| PERF-7 | p95 time to first byte when waking | ≤ 1.5 s | ≤ 500 ms |
| PERF-8 | Memory growth over a 72-hour load test, after hour 1 | ≤ 5% | ≤ 2% |

### Targets for later features

| ID | Measure | Required | Goal |
| --- | --- | --- | --- |
| PERF-9 | Memory after load: one app, `balanced` profile | ≤ 60% of baseline | ≤ 50% of baseline |
| PERF-10 | Dynamic throughput on 4 cores, compared with one worker | ≥ 3× | ≥ 3.6× |
| PERF-11 | Throughput for one shared public page at 200 users, with short caching | ≥ 10× baseline | ≥ 20× baseline |
| PERF-12 | Compiled renderer: CPU per full request, render-heavy pages | ≤ 50% of baseline | ≤ 25% of baseline |
| PERF-13 | Native routes: CPU per full request, render-heavy pages | ≤ 20% of baseline | ≤ 10% of baseline |
| PERF-14 | Memory of an app using only tiers 0 and 3 | ≤ 20% of baseline | ≤ 10% of baseline |

PERF-3, PERF-5 and PERF-6 use the `performance` profile, because smaller heaps cost CPU. Test busy apps at 20, 100 and 200 simultaneous users. Do not claim that every app handles 10× more users, because slow databases and private pages set their own limits.

### Benchmark method

- **Machine:** Linux VPS with 2 vCPU. Run the load generator on a different machine.
- **Memory:** sum proportional set size (PSS) for the host and all workers. Also record cgroup memory.
- **Apps:** a static site, a blog with timed revalidation, a dashboard with a database, an API-heavy app and an image-heavy app, with four copies of each.
- **Runs:** at least five per case. Report the median and spread, and alternate the order of the two systems.
- **Evidence:** commit scripts, raw results, versions and hardware details. Publish cases where next-rs loses.

## Compatibility and testing

The claim is “compatible with Next.js 16.5”, and it is allowed only when all five layers pass.

1. **Unit tests** for routing, cache state, the protocol and lifecycle transitions. Use a fake clock for idle and revalidation tests.
2. **Official deployment suite** at tag `v16.5.3`, using `NEXT_TEST_MODE=deploy` and the `test/deploy-tests-manifest.json` filter. Provide deploy, logs and cleanup scripts that follow the [documented contract](https://nextjs.org/docs/app/api-reference/adapters/testing-adapters).
3. **Comparison tests** that send identical requests to `next start` and next-rs. Compare status, headers, body, cookies and cache behavior, ignoring only a reviewed list of changing values.
4. **Browser tests** with Playwright for navigation, hydration, prefetching, Server Actions and back/forward behavior.
5. **Real apps:** at least 20 open-source Next.js apps, plus fixtures for Auth.js, Prisma, next-intl, Sentry and a native Node module.

### Rules

- Run the official suite against plain `next start` first and save the result. Existing failures there are baseline failures.
- Never edit an upstream test to make it pass.
- Every skip needs an ID, a reason, an owner and a linked issue in `compat/skips.toml`.
- Pull requests run unit tests and a fast compatibility subset. The full suite runs nightly.
- A separate nightly job runs against Next.js `canary` as a warning and does not block merges.
- Publish the pass count, total, skips, commit and date after each full run.

* Run and publish the official suite separately for Node and Bun. Bun results never count toward the Node claim.
* From Phase 6, run all five layers again with compiled routes forced on. A route that differs from tier 1 is a release blocker.

For reference, the [official provider results](https://nextjs.org/docs/pages/api-reference/adapters/supported-providers) list Bun’s own adapter at 3,739 of 3,838 assertions (97.4%) in its 21 October 2026 run. Most of its failures are in styling, data fetching and App Router basics.

## Security

Version 1.0 protects one team’s apps from each other’s failures. It is not a sandbox for hostile code.

| ID | Priority | Requirement |
| --- | --- | --- |
| SEC-1 | P0 | Give each worker only its own environment variables. Never log secret values. |
| SEC-2 | P0 | Remove client copies of internal headers, including `x-matched-path`, `next-resume` and `x-middleware-*`, in any letter case. |
| SEC-3 | P0 | Trust forwarded headers only from configured proxies. |
| SEC-4 | P0 | Reject path traversal and symlinks that leave the build directory. |
| SEC-5 | P0 | Restrict worker and admin sockets with file permissions. |
| SEC-6 | P1 | Run each app under a separate Linux user when started with permission to do so. |
| SEC-7 | P1 | For remote images, enforce configured patterns, block private addresses after DNS resolution and every redirect, and limit size, pixels and time. |
| SEC-8 | P1 | Limit header size, queue length and connection time. Respect Next.js body limits. |
| SEC-9 | P1 | Fuzz the routing, manifest and protocol parsers. |
| SEC-10 | P1 | Fail the build on known vulnerable Rust or npm dependencies unless an exception is reviewed. |

## Phases

Work in order. A phase starts only after a human approves the previous gate. Phase 0 includes a small compiler study, so we learn early whether Phases 6 and 7 are worthwhile.

| Phase | What users get | Release | Size | Risk |
| --- | --- | --- | --- | --- |
| 0. Baseline | Nothing yet; we get evidence | None | Small | Low |
| 1. Drop-in server | One app runs on next-rs, with lower memory settings | 0.1 | Large | Medium |
| 2. Many apps | Idle apps sleep and wake | 0.2 | Medium | Medium |
| 3. Speed and scale | Caching, images and busy-app support | 0.3 | Large | Medium |
| 4. Compatibility | Full Next.js 16.5 feature support | 0.9 | Large | High |
| 5. Production | Safe deploys, limits, metrics and docs | 1.0 | Medium | Medium |
| 6. Compiled renderer | Much less CPU on render-heavy pages | 1.x | Very large | High |
| 7. Native routes | Some routes need no JavaScript engine | 2.0 | Very large | Very high |

Sizes are relative. Set dates after Phase 1 shows the team’s real speed.

### Phase 0: Baseline and feasibility

**Build:** the five benchmark apps, load scripts, the official test setup and a prototype route analyzer.

- [ ] `next start` results are saved for memory, CPU, throughput, latency and startup, on Node and Bun.
- [ ] The official suite runs at `v16.5.3`, with baseline failures recorded.
- [ ] The analyzer scans 20 real apps and reports how many routes could use tiers 2 and 3 (CMP-1).
- [ ] One command repeats the benchmark on a clean machine.

**Decision:** if fewer than 30% of dynamic routes could compile, remove Phase 7 from the plan. If fewer than 30% could use the mixed renderer, remove Phase 6 too.

### Phase 1: Drop-in server

**Build:** the adapter, manifest, router, static serving, Node and Bun workers, and memory profiles.

- [ ] All five apps serve their main flows on Node without source changes. Bun differences are listed.
- [ ] Streaming, disconnects, RSC and Server Actions work.
- [ ] BLD-1 to BLD-3, RTE-1 to RTE-5, CAC-1, RUN-1 to RUN-4 and SEC-1 to SEC-5 pass.
- [ ] PERF-3, PERF-6 and PERF-9 meet their required values.

### Phase 2: Many apps, then decide

**Build:** host-based routing, sleep, wake, crash recovery and status output.

- [ ] 20 apps run together, and APP-1 to APP-4 and OBS-1 pass.
- [ ] PERF-1, PERF-2 and PERF-7 meet their required values.
- [ ] A public demo compares 20 apps on next-rs with 20 on `next start`.
- [ ] Five possible users have tried it or reviewed the demo.

**Stop rule:** if PERF-1 misses 50% of baseline after one focused optimization pass, stop feature work and ask for a decision.

### Phase 3: Speed and scale

**Build:** revalidation, tags, both cache interfaces, images, worker scaling, shared rendering, short caching, caching advice and overload protection.

- [ ] CAC-2 to CAC-7, BSY-1 to BSY-5, OBS-2 and SEC-7 pass.
- [ ] Cache data survives restart without serving another user’s content.
- [ ] PERF-4, PERF-5, PERF-10 and PERF-11 meet their required values.

### Phase 4: Full compatibility

**Build:** middleware, Partial Prerendering, Cache Components, Edge outputs and the remaining routing features.

- [ ] RTE-6 to RTE-9 pass.
- [ ] Every non-skipped official deployment test passes on Node, and a human has approved each skip.
- [ ] Comparison, browser and real-app layers pass.
- [ ] Bun’s results are published with known gaps.

### Phase 5: Production release 1.0

**Build:** zero-downtime deploys, rollback, limits, metrics, packages, documentation and a Docker image that works on Coolify.

- [ ] All P0 and P1 requirements pass.
- [ ] The 72-hour load test meets PERF-8.
- [ ] A new user can migrate an app using only the documentation.
- [ ] At least three outside users have run it for two weeks.

### Phase 6: Compiled renderer

This phase replaces React’s server renderer where it is safe, while workers still run on Node or Bun.

1. **6A, HTML:** compile 20 real components and match React’s HTML.
2. **6B, RSC:** produce the matching RSC payload. This is the hardest step.
3. **6C, whole pages:** connect the renderer to Next.js, with mixed components and streaming.
4. **6D, opt-in release:** let users enable it per route. Consider making it the default only after a full release without a correctness bug.

- [ ] CMP-1 to CMP-7 pass on every supported Next.js version.
- [ ] PERF-12 meets its required value on at least three real apps, not only our test page.
- [ ] All compatibility layers pass with compiled routes forced on.

**Stop rule:** stop after 6B if RSC output cannot match, or if full requests use more than 50% of baseline CPU. Keep the 1.0 server and publish the findings.

### Phase 7: Native routes

This phase removes the JavaScript engine from routes that can work without it.

1. **7A, compare:** build the same five route handlers with our own Rust output, scriptc and Static Hermes. Choose one approach.
2. **7B, handlers:** support simple API routes that use `fetch`, JSON and cached data.
3. **7C, components:** support server components, reusing Phase 6’s output tests.
4. **7D, engine-free apps:** let an app stay entirely on tiers 0 and 3 when all its routes qualify.

- [ ] NAT-1 to NAT-5 pass.
- [ ] PERF-13 and PERF-14 meet their required values on real apps.
- [ ] An outside security review covers native code and process isolation.

**Stop rule:** stop after 7A if no approach is correct and at least twice as fast as tier 2.

### Ongoing work

- Test each new Next.js minor release before supporting it.
- Support for Next.js 17 needs its own plan after its release.
- Repeat the benchmarks against the newest Next.js and Bun at every gate. If they close the gap, reconsider the next phase.

## Instructions for the coding agent

Start with Phase 0. Propose a task list for the current phase only, wait for approval, then work in small, reviewable changes. Do not create packages for later phases early.

```text
next-rs/
  crates/
    next-rs-cli/          commands and configuration
    next-rs-host/         HTTP server and request pipeline
    next-rs-router/       route matching, no I/O
    next-rs-cache/        cache store and revalidation
    next-rs-image/        image optimization
    next-rs-supervisor/   worker lifecycle, scaling and limits
    next-rs-protocol/     manifest and control messages
    next-rs-analyzer/     route checks (prototype in Phase 0)
    next-rs-compiler/     Phase 6 and later
    next-rs-native/       Phase 7 and later
  packages/
    adapter/              Next.js build adapter
    worker/               Node and Bun worker, cache interfaces
    renderer/             Phase 6: compiled renderer, internal APIs isolated here
  fixtures/               test apps
  compat/                 official suite scripts, results, skips
  bench/                  benchmark apps, scripts, raw results
  docs/decisions/         architecture decision records
```

1. Read the Next.js 16.5.3 source and documentation before implementing a behavior. Do not rely on memory.
2. Write a failing test first, and name the requirement ID in the test and commit.
3. Prefer public Next.js interfaces. If an internal one is unavoidable, isolate it in one file and record why.
4. Before each commit, run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` and the worker tests.
5. Use `unsafe` Rust only with a safety comment and human review.
6. Never weaken a test, raise a limit or add a skip to turn a build green.
7. Never report a benchmark or test result that you did not run. Link the raw output.
8. Record design choices that are hard to reverse in `docs/decisions/`.
9. Check licences before copying code, and keep required notices.

**Stop and ask a human when** a fixed decision seems wrong, a gate fails, a requirement conflicts with real Next.js behavior, a skip seems necessary, or a dependency has an unclear licence.

## Risks and open questions

| Risk | Phase | Response |
| --- | --- | --- |
| Broad middleware wakes apps for static pages | 1–4 | Report it in `next-rs check` and measure how often it happens |
| Waking a worker is too slow | 2 | Test compile caching and smaller bundles; keep `always_on` as a fallback |
| Health checks or bots keep apps awake | 2 | Answer health checks in Rust and report what woke each app |
| Smaller heaps crash or slow heavy apps | 1 | Raise limits automatically and offer the `performance` profile |
| Bun behaves differently from Node | 1–5 | Keep Node as default and test each app before switching |
| Apps rely on timers or memory between requests | 2–3 | Detect common cases; recommend `always_on` and one worker |
| Cache mistakes expose private data | 3 | Treat CAC-5 and BSY-3 as release blockers and test with two users |
| React or Next.js internals change | 6–7 | Isolate internal code, pin versions and fall back to tier 1 |
| The compiler produces subtly wrong pages | 6–7 | Compare output with React on every test page and allow instant opt-out |
| Few real routes qualify for compilation | 0, 6–7 | Use the Phase 0 scan to cut the work early |
| Next.js or Bun improves enough by itself | All | Repeat benchmarks and review the product case at every gate |

### Decisions needed from the owner

- [ ] Crate name (next-rs is already taken on crates.io, but free on npm) and a trademark check on using “Next”
- [ ] Open-source licence
- [ ] Who approves phase gates
- [ ] Which real apps join the benchmark set
- [ ] Whether 1.0 needs built-in TLS for users without a reverse proxy

## Sources

- [Next.js: Output Types](https://nextjs.org/docs/app/api-reference/adapters/output-types)
- [Next.js: Invoking Entrypoints](https://nextjs.org/docs/app/api-reference/adapters/invoking-entrypoints)
- [Next.js: Runtime Integration](https://nextjs.org/docs/app/api-reference/adapters/runtime-integration)
- [Next.js: Testing Adapters](https://nextjs.org/docs/app/api-reference/adapters/testing-adapters)
- [Next.js: Support Policy](https://nextjs.org/support-policy)
- [Nexide: benchmarks and architecture](https://github.com/sonquer/nexide)

* [Next.js: Adapter Support by Provider](https://nextjs.org/docs/pages/api-reference/adapters/supported-providers)
* [tsc-rs: TypeScript compiler port to Rust](https://github.com/pingdotgg/ts-rust)
* [InfoQ: Vercel’s scriptc](https://infoq.com/news/2026/09/vercel-scriptc-node)
* [Static Hermes: compiling a Node program to native](https://speakerdeck.com/tmikov2023/compiling-a-real-world-cli-tool-to-native-with-static-hermes)
* First measurements: `react-renderer-experiment.zip`, plus a later run comparing Node settings and Bun, 23 December 2026
