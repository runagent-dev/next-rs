// The protected set (from tsc-rs): once a test passes, it must keep passing, by name, and new
// passes never pay for lost ones. Pure functions; scripts/suite.sh and scripts/protected.mjs do the
// I/O. Tests: scripts/lib/protected.test.mjs.
//
// A test record is { suite, name, status } with suite relative to the Next.js checkout and status
// "passed", "failed" or "skipped". A protected entry is the string "<suite> > <name>".

const RANK = { skipped: 0, failed: 1, passed: 2 };

export const key = (t) => `${t.suite} > ${t.name}`;

function relativeSuite(path, roots) {
  for (const root of roots) {
    const prefix = root.endsWith('/') ? root : `${root}/`;
    if (path.startsWith(prefix)) return path.slice(prefix.length);
  }
  return path;
}

/**
 * Jest JSON reports (run-tests.js --json) to sorted test records. A suite that failed before any
 * test ran (for example a failed deploy) becomes one failed record named "(suite)". When a test
 * appears more than once (retries), its best status wins.
 */
export function normalizeJest(reports, roots) {
  roots = Array.isArray(roots) ? roots : [roots];
  const best = new Map();
  const put = (t) => {
    const k = key(t);
    const old = best.get(k);
    if (!old || RANK[t.status] > RANK[old.status]) best.set(k, t);
  };
  for (const report of reports) {
    for (const file of report.testResults ?? []) {
      const suite = relativeSuite(file.name, roots);
      const assertions = file.assertionResults ?? [];
      if (assertions.length === 0) {
        put({ suite, name: '(suite)', status: file.status === 'passed' ? 'passed' : 'failed' });
      }
      for (const a of assertions) {
        const status = a.status === 'passed' ? 'passed' : a.status === 'failed' ? 'failed' : 'skipped';
        put({ suite, name: a.fullName, status });
      }
    }
  }
  return [...best.values()].sort((a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
}

export function summarize(tests) {
  const count = (s) => tests.filter((t) => t.status === s).length;
  return {
    total: tests.length,
    passed: count('passed'),
    failed: count('failed'),
    skipped: count('skipped'),
    suites: new Set(tests.map((t) => t.suite)).size,
  };
}

/**
 * Compares a run with the protected set.
 * lost: protected tests that ran and did not pass. missing: protected tests that did not run at
 * all (a rename or a shard that never ran; both block like a loss). newPasses: passes that are
 * not protected yet. With { partial: true } (a run of some suites only), protected tests of
 * suites that did not run are not checked; a protected test missing from a suite that ran still is.
 */
export function compare(protectedSet, tests, { partial = false } = {}) {
  const byKey = new Map(tests.map((t) => [key(t), t]));
  const ranSuites = new Set(tests.map((t) => t.suite));
  const lost = [];
  const missing = [];
  for (const k of protectedSet) {
    if (partial && !ranSuites.has(k.slice(0, k.indexOf(' > ')))) continue;
    const t = byKey.get(k);
    if (!t) missing.push(k);
    else if (t.status !== 'passed') lost.push(k);
  }
  const protectedKeys = new Set(protectedSet);
  const newPasses = tests.filter((t) => t.status === 'passed' && !protectedKeys.has(key(t))).map(key);
  return { ok: lost.length === 0 && missing.length === 0, lost, missing, newPasses };
}

/** The protected set after a run: the old set plus the run's passes. Never removes an entry. */
export function accept(protectedSet, tests) {
  const out = new Set(protectedSet);
  for (const t of tests) if (t.status === 'passed') out.add(key(t));
  return [...out].sort();
}

/**
 * The test files that run-tests.js started, by its log, and that have no report among `files` (the
 * names in raw/). Without this check their tests would just be missing from the numbers.
 */
export function lostReports(log, files) {
  const started = new Set([...log.matchAll(/^Starting (\S+\.test\.\w+) retry \d+\/\d+/gm)].map((m) => m[1]));
  const reported = new Set(files.map((f) => f.replace(/\.results\.json$/, '').replaceAll('__', '/')));
  return [...started].filter((suite) => !reported.has(suite)).sort();
}
