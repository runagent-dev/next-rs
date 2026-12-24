# 0001: Development workflow, oracle-driven TDD

Status: proposed, 2026-12-23

## Context

The PRD asks for test-first work (rule 2), one fixed set of pre-commit checks (rule 4), and a
compatibility claim that only holds when Next.js's own behavior is the reference. pingdotgg/ts-rust
(tsc-rs) ports a large, exact-behavior system, and its workflow shows what keeps such a port honest:

- every answer is checked against a **pinned upstream oracle**, and the pin lives in one file;
- **one verify script** is the gate for people, hooks and CI;
- a **protected set**: tests that passed keep passing, by name, and new passes do not pay for lost ones;
- strict workspace lints (`unsafe_code` forbidden, clippy pedantic);
- every tool lives in `scripts/` and prints its usage with `help`; long jobs end in `DONE` or `FAIL`;
- LF line endings enforced, because tests compare bytes.

Some of its practices fit its scale and not ours yet: remote build hosts, capped Cargo slots,
nightly-only builds, multi-agent review rules. We leave those out.

## Decision

1. **Oracle.** `compat/upstream.json` pins Next.js (tag `v16.5.3`, commit `975316f40fa3`).
   `compat/oracle` installs exactly that version. Expected values come from it wherever it can
   produce them; goldens are generated, never edited, and `scripts/oracle.sh check` proves they are
   current.
2. **Gate.** `scripts/verify.sh` runs fmt, clippy `-D warnings`, `cargo test`, the script tests, the
   requirement-ID check and the golden check. The pre-push hook and CI run the same script.
3. **TDD in commits.** The `commit-msg` hook rejects production code without a test change or
   without a PRD requirement ID, unless a trailer gives the reason.
4. **Traceability.** Test names carry requirement IDs; `scripts/reqs.mjs` reports coverage.
5. **Toolchain.** `rust-toolchain.toml` pins Rust 1.100.1; `.nvmrc` pins Node 22.
6. **Protected set** for layers 2 to 5: `compat/protected/<target>.json`, checked after every
   official-suite run (`scripts/protected.mjs`). It only grows; a removal is a reviewed hand edit.
7. **Official suite** through the documented adapter test contract, with plain `next start` as the
   first target (`compat/targets/next-start`), so baseline failures are known before next-rs runs.

## Consequences

- Goldens make `cargo test` fast and hermetic; only `verify.sh` needs Node.
- Changing the Next.js pin is one reviewable commit: the pin, then `oracle.sh regen` and its diff.
- The hook can be bypassed with `git commit --no-verify`; CI is the real enforcement for the gate,
  review is for the commit rules.
