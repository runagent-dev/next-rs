<img src="assets/icon.svg" width="64" height="64" alt="">

# next-rs

A Rust host for Next.js apps. The goal: run existing apps with far less memory and CPU. Status:
Phase 1 (drop-in server), not ready for production. See [the PRD](docs/prd.md).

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

`next/image` works without sharp and without a worker: Rust makes the images, each in a process
of its own ([decision](docs/decisions/0003-image-optimizer.md),
[measurements](bench/results/images.md)).

Not supported yet: middleware (`proxy.ts`), the Edge runtime, i18n routing and rewrites to other
servers and `useFileSystemPublicRoutes: false`, which `next-rs build` refuses by name. Measurements
of memory, CPU and latency are in [bench/results/phase1.md](bench/results/phase1.md).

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
