#!/usr/bin/env node
// Fails when a crate or an npm package of a lock file in Git has a known vulnerability (SEC-10).
// usage: node scripts/audit.mjs check     ask https://osv.dev about every one
//        node scripts/audit.mjs help      this text
// It sends the names and versions of the public packages, and nothing else. A reviewed exception goes to
// scripts/audit-exceptions.json: [{ "id": "RUSTSEC-…", "reason": "…" }]. CI runs this for each pull request and
// each day. It is not in scripts/verify.sh, whose result must not depend on the network.
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { cargoPackages, judge, npmPackages } from './lib/audit.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const [command] = process.argv.slice(2);
if (command !== 'check') {
  const text = readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n');
  console.log(text.slice(1, 7).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(['help', '-h', '--help'].includes(command) ? 0 : 2);
}

/** Asks again when the network or the database fails: that says nothing about our packages. */
async function ask(path, body) {
  for (let left = 3; ; left--) {
    try {
      const answer = await fetch(`https://api.osv.dev/v1/${path}`, { method: body ? 'POST' : 'GET', body: body && JSON.stringify(body), signal: AbortSignal.timeout(20_000) });
      if (!answer.ok) throw new Error(`osv.dev: ${answer.status} for ${path}`);
      return await answer.json();
    } catch (error) {
      if (left === 0) throw error;
      await new Promise((resolve) => setTimeout(resolve, 2000));
    }
  }
}

const read = (path) => readFileSync(join(root, path), 'utf8');
const locks = execFileSync('git', ['ls-files', '*Cargo.lock', '*package-lock.json'], { cwd: root, encoding: 'utf8' }).trim().split('\n');
const packages = locks.flatMap((path) => (path.endsWith('.json') ? npmPackages : cargoPackages)(read(path)));
const queries = packages.map(({ ecosystem, name, version }) => ({ package: { ecosystem, name }, version }));
const { results } = await ask('querybatch', { queries });
if (results?.length !== packages.length) throw new Error('osv.dev did not answer for every package');
const known = [];
for (const [i, { vulns = [], next_page_token: more }] of results.entries()) {
  if (more) throw new Error(`osv.dev has more advisories for ${packages[i].name} than one answer holds`);
  if (vulns.length > 0) known.push({ ...packages[i], advisories: await Promise.all(vulns.map(({ id }) => ask(`vulns/${id}`))) });
}
const file = join(root, 'scripts/audit-exceptions.json');
const { problems, notes } = judge(known, existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : []);
for (const note of notes) console.log(`note: ${note}`);
for (const problem of problems) console.error(`audit: ${problem}`);
console.log(`audit: ${packages.length} packages in ${locks.length} lock files, ${problems.length} problems, ${notes.length} notes`);
process.exit(problems.length > 0 ? 1 : 0);
