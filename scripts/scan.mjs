#!/usr/bin/env node
// Runs `next-rs analyze` on the real apps of compat/real-apps.json (CMP-1, the Phase 0 decision).
// usage: node scripts/scan.mjs run [report.md]   fetch the apps at their pins, analyze them, and
//                                                write the report (default: only print it)
//        node scripts/scan.mjs help              this text
// Apps are fetched to ~/.cache/next-rs/scan and never installed, built or run. Raw reports go to
// target/scan/<app>.json. Eight apps at a time; about a minute when they are already fetched.
import { execFile } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { summarizeApp, total } from './lib/scan.mjs';

const exec = promisify(execFile);
const self = fileURLToPath(import.meta.url);
const root = join(dirname(self), '..');
const [cmd, reportFile] = process.argv.slice(2);
if (cmd !== 'run') {
  console.log(readFileSync(self, 'utf8').split('\n').slice(1, 8).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(['help', '-h', '--help'].includes(cmd) ? 0 : 2);
}

const { repos } = JSON.parse(readFileSync(join(root, 'compat/real-apps.json'), 'utf8'));
const cache = join(homedir(), '.cache/next-rs/scan');
const raw = join(root, 'target/scan');
mkdirSync(raw, { recursive: true });
const git = async (dir, ...args) => (await exec('git', ['-C', dir, ...args], { maxBuffer: 1 << 28 })).stdout;

await exec('cargo', ['build', '--release', '--locked', '-p', 'next-rs-cli'], { cwd: root });

async function scanRepo([repo, { commit, apps }]) {
  const dir = join(cache, repo.replace('/', '__'));
  if (!existsSync(join(dir, '.git'))) {
    mkdirSync(dir, { recursive: true });
    await git(dir, 'init', '-q');
    await git(dir, 'remote', 'add', 'origin', `https://github.com/${repo}`);
  }
  if ((await git(dir, 'rev-parse', 'HEAD').catch(() => '')).trim() !== commit) {
    await git(dir, 'fetch', '-q', '--depth', '1', 'origin', commit);
    await git(dir, 'checkout', '-q', '--detach', commit);
  }
  const packages = (await git(dir, 'ls-files', '-z', 'package.json', '**/package.json')).split('\0').filter(Boolean);
  const names = new Set();
  for (const file of packages) {
    try {
      names.add(JSON.parse(readFileSync(join(dir, file), 'utf8')).name);
    } catch {
      // A template or a test fixture that is not JSON.
    }
  }
  names.delete(undefined);
  return Promise.all(
    apps.map(async (app) => {
      const { stdout } = await exec(join(root, 'target/release/next-rs'), ['analyze', join(dir, app), '--json'], { maxBuffer: 1 << 30 });
      const name = app === '.' ? repo : `${repo}/${app}`;
      writeFileSync(join(raw, `${name.replaceAll('/', '__')}.json`), stdout);
      return { name, commit, ...summarizeApp(JSON.parse(stdout).routes, names) };
    }),
  );
}

const queue = Object.entries(repos);
const results = [];
await Promise.all(
  Array.from({ length: 8 }, async () => {
    for (let next = queue.shift(); next; next = queue.shift()) results.push(...(await scanRepo(next)));
  }),
);
results.sort((a, b) => (a.name.toLowerCase() < b.name.toLowerCase() ? -1 : 1));

const t = total(results);
const pct = (x) => (x === null ? '–' : `${Math.round(x * 1000) / 10}%`);
const share = (part, whole) => (whole ? `${part} of ${whole} (${pct(part / whole)})` : '–');
const row = (name, a) =>
  `| ${name} | ${share(a.native, a.dynamic)} | ${share(a.nativeBestCase, a.dynamic)} | ${share(a.pagesCompiled, a.pages)} | ${share(a.componentsCompiled, a.components)} |`;
const md = [
  `| App | Tier 3: dynamic routes | Tier 3, best case | Tier 2 or 3: dynamic pages | Components that compile |`,
  '| --- | --- | --- | --- | --- |',
  ...results.map((a) => row(`[${a.name}](https://github.com/${a.name.split('/').slice(0, 2).join('/')}/tree/${a.commit})`, a)),
  row('**All apps, pooled**', t),
  `| **Median app** | ${pct(t.medianNative)} | | ${pct(t.medianPagesCompiled)} | ${pct(t.medianComponentsCompiled)} |`,
].join('\n');
if (reportFile) {
  // Only the table between the markers is generated; the text around it is written by hand.
  const [start, end] = ['<!-- scan:start -->', '<!-- scan:end -->'];
  const old = existsSync(reportFile) ? readFileSync(reportFile, 'utf8') : `${start}\n${end}\n`;
  if (!old.includes(start) || !old.includes(end)) throw new Error(`${reportFile} has no ${start} and ${end}`);
  writeFileSync(reportFile, `${old.slice(0, old.indexOf(start))}${start}\n${md}\n${old.slice(old.indexOf(end))}`);
}
console.log(md);
