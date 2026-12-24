// Requirement IDs of the PRD (docs/prd.md) and the requirement IDs named in test names.
// Pure functions: scripts/reqs.mjs does the I/O. Tests: scripts/lib/requirements.test.mjs.

/** The rows of every PRD table whose first cell is an ID such as `RTE-1` or `PERF-12`. */
export function parseRequirements(markdown) {
  const reqs = new Map();
  for (const line of markdown.split('\n')) {
    const cells = line.split('|').map((c) => c.trim());
    // A table row: | ID | ... |, so cells[0] is empty and cells[1] is the ID.
    if (cells.length < 4 || cells[0] !== '') continue;
    const id = cells[1];
    if (!/^[A-Z]{2,5}-\d+$/.test(id)) continue;
    const priority = /^(P[0-2]|R)$/.test(cells[2]) ? cells[2] : undefined;
    const text = priority ? cells[3] : cells[2];
    if (!reqs.has(id)) reqs.set(id, { id, priority, text });
  }
  return reqs;
}

/** The family prefixes of the given IDs (`RTE`, `PERF`, ...). */
export function prefixesOf(ids) {
  return [...new Set([...ids].map((id) => id.split('-')[0]))].sort();
}

/**
 * The requirement IDs that a test name names, in the form `RTE-1` or `rte_1`, for the given
 * prefixes only. `cmp_1_routes` names CMP-1; `cmp_12` names CMP-12, not CMP-1.
 */
export function idsInName(name, prefixes) {
  const alt = prefixes.join('|');
  const re = new RegExp(`(?<![A-Za-z0-9])(${alt})[-_](\\d+)(?![0-9])`, 'gi');
  const ids = new Set();
  for (const m of name.matchAll(re)) ids.add(`${m[1].toUpperCase()}-${Number(m[2])}`);
  return [...ids];
}

/** Test names from `cargo test -- --list --format terse` output (`path::name: test`). */
export function parseCargoList(output) {
  return output
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l.endsWith(': test'))
    .map((l) => l.slice(0, -': test'.length));
}

/** Test titles in a `node:test` file: test('...'), it("..."), describe(`...`). */
export function parseNodeTestTitles(source) {
  const re = /\b(?:test|it|describe)\s*\(\s*(['"`])((?:\\.|(?!\1).)*)\1/g;
  return [...source.matchAll(re)].map((m) => m[2]);
}

/**
 * Coverage of each requirement by test names. Returns { rows, unknown } where unknown lists the
 * test names that name an ID the PRD does not have.
 */
export function coverage(reqs, testNames) {
  const prefixes = prefixesOf(reqs.keys());
  const byId = new Map([...reqs.keys()].map((id) => [id, []]));
  const unknown = [];
  for (const name of testNames) {
    for (const id of idsInName(name, prefixes)) {
      if (byId.has(id)) byId.get(id).push(name);
      else unknown.push({ name, id });
    }
  }
  const rows = [...reqs.values()].map((r) => ({ ...r, tests: byId.get(r.id) }));
  return { rows, unknown };
}
