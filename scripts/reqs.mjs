#!/usr/bin/env node
// Requirement coverage: which PRD requirements (docs/prd.md) have tests that name them.
// usage: node scripts/reqs.mjs coverage [--all]   table of requirements and their test counts
//                                                  (default: P0, P1 and R; --all adds P2 and PERF)
//        node scripts/reqs.mjs check              fail if a test names an ID the PRD does not have
//        node scripts/reqs.mjs help               this text
// A test names a requirement in its name: Rust `fn rte_1_matches_catch_all`, JS
// test('RTE-1 matches catch-all'). Tests come from `cargo test --workspace -- --list` and the
// node:test files (*.test.mjs) of the repo.
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { coverage, parseCargoList, parseNodeTestTitles, parseRequirements } from './lib/requirements.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const [cmd, ...flags] = process.argv.slice(2);

if (!cmd || ['help', '-h', '--help'].includes(cmd)) {
  const text = readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n');
  console.log(text.slice(1, 9).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(cmd ? 0 : 2);
}

function nodeTestFiles(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (['node_modules', 'target', '.git', '.next'].includes(e.name)) continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) nodeTestFiles(p, out);
    else if (e.name.endsWith('.test.mjs')) out.push(p);
  }
  return out;
}

function testNames() {
  const cargo = execFileSync('cargo', ['test', '--workspace', '--locked', '--quiet', '--', '--list', '--format', 'terse'], {
    cwd: root,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  const node = nodeTestFiles(root).flatMap((f) => parseNodeTestTitles(readFileSync(f, 'utf8')));
  return [...parseCargoList(cargo), ...node];
}

const reqs = parseRequirements(readFileSync(join(root, 'docs/prd.md'), 'utf8'));
const { rows, unknown } = coverage(reqs, testNames());

if (cmd === 'check') {
  for (const u of unknown) console.error(`reqs: test "${u.name}" names ${u.id}, which docs/prd.md does not have`);
  if (unknown.length) process.exit(1);
  console.log(`reqs: ${rows.filter((r) => r.tests.length).length} of ${rows.length} requirements have tests; no unknown IDs`);
} else if (cmd === 'coverage') {
  const all = flags.includes('--all');
  const shown = rows.filter((r) => all || ['P0', 'P1', 'R'].includes(r.priority));
  const pad = (s, n) => String(s).padEnd(n);
  console.log(`${pad('ID', 9)}${pad('Prio', 6)}${pad('Tests', 7)}Requirement`);
  for (const r of shown) console.log(`${pad(r.id, 9)}${pad(r.priority ?? '-', 6)}${pad(r.tests.length, 7)}${r.text}`);
  const covered = shown.filter((r) => r.tests.length).length;
  console.log(`\n${covered} of ${shown.length} shown requirements have at least one test.`);
} else {
  console.error(`reqs: unknown command '${cmd}' (try help)`);
  process.exit(2);
}
