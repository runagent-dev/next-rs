# 0002: Drop native routes (Phase 7), and start Phase 1

Status: accepted by the owner, 2026-12-24

## Context

The PRD removes Phase 7 if fewer than 30% of dynamic routes could compile to native code. The
[scan of 24 real apps](../results/phase0-real-app-scan.md) found 1.4%, and 3% in the best case:
almost every route reaches an npm package.

## Decision

- Phase 7, its requirements (NAT-1 to NAT-5) and its targets (PERF-13, PERF-14) leave the PRD.
  Their IDs are not used again.
- Phase 6 (compiled renderer) stays.
- Phase 1 (the server) starts before the rest of the Phase 0 gate: the `next start` benchmarks on
  Node and Bun are done alongside it. No memory or CPU saving is claimed before they exist.
- The licence is Apache-2.0.

## Consequences

`next-rs analyze` still reports tier 3, so the scan can be repeated if compiling npm packages
becomes practical.
