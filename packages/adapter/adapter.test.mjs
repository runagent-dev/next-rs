import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { copy, unsupported } from './index.mjs';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../..', import.meta.url));
const oracle = join(root, 'compat/oracle');
const skip = existsSync(join(oracle, 'node_modules/next')) ? false : 'the oracle is not installed (scripts/setup.sh)';
const dirs = [];
after(() => dirs.forEach((dir) => rmSync(dir, { recursive: true, force: true })));

/** Builds a copy of a fixture with the adapter. The copy lives in the oracle, for its `next`. */
function build(fixture) {
  const dir = mkdtempSync(join(oracle, '.work-'));
  dirs.push(dir);
  cpSync(join(root, fixture), dir, { recursive: true });
  const out = join(dir, '.next-rs');
  const env = { ...process.env, NEXT_TELEMETRY_DISABLED: '1', NEXT_RS_OUT: out, NEXT_ADAPTER_PATH: join(root, 'packages/adapter/index.mjs') };
  return new Promise((resolve) => {
    execFile(process.execPath, [join(oracle, 'node_modules/next/dist/bin/next'), 'build'], { cwd: dir, env }, (error, stdout, stderr) => {
      resolve({ dir, out, code: error?.code ?? 0, log: stdout + stderr });
    });
  });
}

let basic;
let tiers;
before(async () => {
  if (!skip) [basic, tiers] = await Promise.all([build('fixtures/apps/basic'), build('fixtures/analyze/tiers')]);
}, { timeout: 120_000 });

test('BLD-1 an unmodified app gives a manifest with every kind of output', { skip }, () => {
  assert.equal(basic.code, 0, basic.log);
  // Not an error, because most apps have the setting without using it.
  assert.match(basic.log, /next\/image does not work yet/);
  const m = JSON.parse(readFileSync(join(basic.out, 'next-rs-manifest.json'), 'utf8'));
  assert.equal(m.schemaVersion, 1);
  assert.equal(m.nextVersion, '16.5.3');
  const { outputs } = m;
  assert.equal(outputs['/dash'].type, 'function');
  assert.equal(outputs['/api/hello'].type, 'function');
  assert.equal(outputs['/'].type, 'prerender');
  assert.match(outputs['/'].page.headers['content-type'][0], /^text\/html/);
  // A prerender keeps the function that renders it again.
  assert.match(outputs['/docs/a'].run, /docs\/\[slug\]\/page\.js$/);
  // Rendered on the first request: nothing to send without a worker.
  assert.deepEqual(Object.keys(outputs['/old/[id]']), ['type', 'kind', 'run', 'readOnly', 'bypassFor']);
  // A page without data has no function.
  assert.deepEqual(Object.keys(outputs['/plain']), ['type', 'kind', 'readOnly', 'bypassFor', 'page']);
  // The app's own not-found page, already rendered.
  assert.match(m.notFound.run, /_not-found\/page\.js$/);
  assert.equal(m.notFound.page.status, 404);
  assert.equal(m.routing.beforeMiddleware[0].priority, true);
  // Public files are part of the build, under their URL-encoded path.
  assert.equal(outputs['/deep/a%20b.svg'].contentType, 'image/svg+xml');
  const chunk = Object.entries(outputs).find(([path]) => path.startsWith('/_next/static/chunks/'))[1];
  assert.equal(chunk.immutable, true);
  // A build id or path of this machine must not leak into the manifest.
  assert.ok(!JSON.stringify(m).includes(basic.dir));
});

test('BLD-2 every file the manifest names is in the output, by a relative path', { skip }, () => {
  const m = JSON.parse(readFileSync(join(basic.out, 'next-rs-manifest.json'), 'utf8'));
  const files = Object.values(m.outputs).flatMap((o) => [o.file, o.run, o.page?.file]).filter(Boolean);
  assert.ok(files.length > 20);
  for (const file of files) {
    assert.ok(!file.startsWith('/') && !file.split('/').includes('..'), file);
    assert.ok(existsSync(join(basic.out, 'files', file)), file);
  }
});

test('BLD-3 an unsupported output fails the build with its name and the reason', { skip }, () => {
  assert.notEqual(tiers.code, 0);
  assert.match(tiers.log, /next-rs cannot run this app:/);
  assert.match(tiers.log, /\/edge: uses the Edge runtime/);
  assert.ok(!existsSync(join(tiers.out, 'next-rs-manifest.json')));
  assert.deepEqual(existsSync(tiers.out) ? readdirSync(tiers.out) : [], []);
});

test('BLD-3 a rewrite to another server and middleware are refused by name', () => {
  const none = { pages: [], pagesApi: [], appPages: [], appRoutes: [] };
  const routing = { beforeFiles: [], afterFiles: [{ source: '/ph/:p*', destination: 'https://example.com/$1' }], fallback: [] };
  const found = unsupported({ outputs: { ...none, middleware: { sourcePage: 'proxy' } }, config: {}, routing });
  assert.equal(found.length, 2);
  assert.match(found[0], /^next\.config rewrite \/ph\/:p\*: goes to another server/);
  assert.match(found[1], /^proxy: is middleware/);
});

test('BLD-2 links stay links, also before their target is there, as pnpm needs', () => {
  const dir = mkdtempSync(join(tmpdir(), 'next-rs-copy-'));
  dirs.push(dir);
  mkdirSync(join(dir, 'store/react'), { recursive: true });
  mkdirSync(join(dir, 'node_modules'));
  symlinkSync('../store/react', join(dir, 'node_modules/react'));
  copy(join(dir, 'node_modules/react'), join(dir, 'out/node_modules/react'));
  assert.equal(readlinkSync(join(dir, 'out/node_modules/react')), '../store/react');
  // A file keeps its time to the millisecond, because its ETag holds it.
  writeFileSync(join(dir, 'a.txt'), 'a');
  utimesSync(join(dir, 'a.txt'), 1, 1_700_000_000.1239);
  copy(join(dir, 'a.txt'), join(dir, 'out/a.txt'));
  assert.equal(statSync(join(dir, 'out/a.txt')).mtime.getTime(), statSync(join(dir, 'a.txt')).mtime.getTime());
});
