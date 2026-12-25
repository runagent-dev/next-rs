#!/usr/bin/env node
// Results of the official Next.js suite and the protected set (passing tests stay passing).
// usage: node scripts/protected.mjs ingest <run-dir> <nextjs-dir>   raw/*.results.json -> tests.json, summary.json
//        node scripts/protected.mjs check <target> <run-dir> [--partial]
//                                       fail if a protected test of <target> did not pass in the run;
//                                       --partial checks only the suites that ran
//        node scripts/protected.mjs accept <target> <run-dir>   add the run's passes to the set
//        node scripts/protected.mjs help                        this text
// The set is compat/protected/<target>.json, one "<suite> > <test name>" per line. It only grows:
// accept never removes an entry. Removing one (a renamed upstream test, a pin bump) is a reviewed
// change by hand, with the reason in the commit.
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { accept, compare, lostReports, normalizeJest, summarize } from './lib/protected.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const [cmd, ...args] = process.argv.slice(2);
const positional = args.filter((a) => !a.startsWith('--'));

function usage(code) {
  const text = readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n');
  console.log(text.slice(1, 11).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(code);
}
if (!cmd || ['help', '-h', '--help'].includes(cmd)) usage(cmd ? 0 : 2);

const setPath = (target) => {
  if (!/^[a-z0-9-]+$/.test(target ?? '')) {
    console.error(`protected: bad target name '${target}'`);
    process.exit(2);
  }
  return join(root, 'compat/protected', `${target}.json`);
};
const readSet = (target) => (existsSync(setPath(target)) ? JSON.parse(readFileSync(setPath(target), 'utf8')) : []);
const writeSet = (target, set) => {
  mkdirSync(dirname(setPath(target)), { recursive: true });
  writeFileSync(setPath(target), `[\n${set.map((k) => `  ${JSON.stringify(k)}`).join(',\n')}\n]\n`);
};
const readTests = (runDir) => JSON.parse(readFileSync(join(runDir, 'tests.json'), 'utf8'));
const list = (title, items, max = 50) => {
  if (!items.length) return;
  console.log(`${title} (${items.length}):`);
  for (const k of items.slice(0, max)) console.log(`  ${k}`);
  if (items.length > max) console.log(`  ... and ${items.length - max} more`);
};

if (cmd === 'ingest') {
  const [runDir, nextjsDir] = positional.map((p) => resolve(p));
  if (!runDir || !nextjsDir) usage(2);
  const rawDir = join(runDir, 'raw');
  const files = existsSync(rawDir) ? readdirSync(rawDir).filter((f) => f.endsWith('.results.json')) : [];
  if (files.length === 0) {
    // A run that produced no results must never look like a clean run.
    console.error(`protected: no *.results.json in ${rawDir}; the run produced nothing to check`);
    process.exit(1);
  }
  const reports = files.map((f) => JSON.parse(readFileSync(join(rawDir, f), 'utf8')));
  const tests = normalizeJest(reports, [nextjsDir]);
  writeFileSync(join(runDir, 'tests.json'), `${JSON.stringify(tests, null, 1)}\n`);
  const summary = summarize(tests);
  writeFileSync(join(runDir, 'summary.json'), `${JSON.stringify({ ...summary, reports: files.length }, null, 2)}\n`);
  console.log(
    `suite: ${summary.passed} passed, ${summary.failed} failed, ${summary.skipped} skipped of ${summary.total} tests in ${summary.suites} suites`,
  );
  // Written by scripts/suite.sh. A merged run has none: each of its parts was checked by itself.
  const log = join(runDir, 'run.log');
  const lost = existsSync(log) ? lostReports(readFileSync(log, 'utf8'), files) : [];
  if (lost.length > 0) {
    list('INCOMPLETE: these test files ran and left no results', lost);
    process.exit(1);
  }
} else if (cmd === 'check') {
  const [target, runDir] = positional;
  if (!target || !runDir) usage(2);
  const r = compare(readSet(target), readTests(runDir), { partial: args.includes('--partial') });
  list('LOST: protected tests that no longer pass', r.lost);
  list('MISSING: protected tests that did not run', r.missing);
  console.log(`protected: ${r.newPasses.length} new passes not yet protected (accept them with: node scripts/protected.mjs accept ${target} ${runDir})`);
  if (!r.ok) {
    console.log('protected: FAIL. New passes never pay for lost ones.');
    process.exit(1);
  }
  console.log('protected: every protected test passed');
} else if (cmd === 'accept') {
  const [target, runDir] = positional;
  if (!target || !runDir) usage(2);
  const before = readSet(target);
  const after = accept(before, readTests(runDir));
  writeSet(target, after);
  console.log(`protected: ${target} has ${after.length} tests (+${after.length - before.length})`);
} else {
  console.error(`protected: unknown command '${cmd}' (try help)`);
  process.exit(2);
}
