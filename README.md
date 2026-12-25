<img src="assets/icon.svg" width="64" height="64" alt="">

# next-rs

A Rust host for Next.js apps: run existing apps with far less memory and CPU. Status: Phase 0
(baseline and feasibility). See [the PRD](docs/prd.md).

## Develop

```sh
scripts/setup.sh     # checks Rust, cc and Node 22+, installs the Next.js oracle and git hooks
scripts/verify.sh    # the gate: fmt, clippy, tests, requirement IDs, oracle goldens
```

Read [AGENTS.md](AGENTS.md) for the test-first loop and [docs/testing.md](docs/testing.md) for how
the Next.js oracle produces expected values.

## Licence

[Apache-2.0](LICENSE)
