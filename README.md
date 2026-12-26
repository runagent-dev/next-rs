<img src="assets/icon.svg" width="64" height="64" alt="">

# next-rs

A Rust host for Next.js apps. The goal: run existing apps with far less memory and CPU. Status:
Phase 2 (many apps on one server), not ready for production. See [the PRD](docs/prd.md).

## Try it

With an app on Next.js 16.5.3 and Node 22+:

```sh
cargo build --release
target/release/next-rs build path/to/app          # runs its build with the next-rs adapter
target/release/next-rs start path/to/app/.next-rs # replaces `next start`
```

Rust sends static files and prerendered pages. The original Next.js handlers render the rest in a
Node process that starts on the first request that needs it. With `--runtime bun` they run on Bun:
more requests per second, but [more memory and some differences](docs/testing.md#the-worker-on-bun).

### Many apps on one server

```toml
# next-rs.toml
[server]
listen = "0.0.0.0:3000"
admin_socket = "admin.sock"

[[apps]]
name = "shop"
build = "/srv/shop/.next-rs"
hosts = ["shop.example.com"]
env_file = "shop.env"
```

`next-rs serve -c next-rs.toml` finds the app by the host name. An app that nobody uses for 10 minutes sleeps: its
worker ends, its files and unchanging prerendered pages still work, and the next request that needs the worker
starts it again. Pages with `revalidate` still need the worker.
`next-rs status` shows what each app does and uses. An app with timers of its own needs `always_on = true`
([decision](docs/decisions/0004-many-apps.md)). With 20 small apps of which 2 are in use, next-rs needed 10% of the
memory of 20 times `next start` ([measurements and limits](bench/results/many.md)).

`next/image` works without sharp and without a worker: Rust makes the images, each in a process
of its own ([decision](docs/decisions/0003-image-optimizer.md),
[measurements](bench/results/images.md)).

Middleware runs in the worker (`proxy.ts` on Node or Bun, `middleware.ts` in the Edge sandbox of Next.js), and Rust
applies its answer ([decision](docs/decisions/0005-middleware.md)). An app whose `matcher` covers files and
prerendered pages needs its worker for those too.

Rewrites to other servers go straight from Rust, without the worker unless middleware matches the request.

The languages of `i18n` in next.config work: in the address, on their domains, and by the language of the browser.

Not supported yet: pages and routes with the Edge runtime and middleware in Go, which
`next-rs build` refuses by name, and WebSockets through rewrites to other servers. Measurements of memory, CPU and latency are in [bench/results/phase1.md](bench/results/phase1.md).

The output has `.env` and `.env.production`, but not `.env.local` and `.env.production.local`, as with
`output: 'standalone'`. `next start` reads those too, so set their variables where the server runs.

## Develop

```sh
scripts/setup.sh     # checks Rust, cc and Node 22+, installs the Next.js oracle and git hooks
scripts/verify.sh    # the gate: fmt, clippy, tests, requirement IDs, oracle goldens
```

Read [AGENTS.md](AGENTS.md) for the test-first loop and [docs/testing.md](docs/testing.md) for how
the Next.js oracle produces expected values.

## Licence

[Apache-2.0](LICENSE). This software is based in part on the work of the Independent JPEG Group.
