import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { copy, rootOf, routingRules, unsupported, withoutBun } from './index.mjs';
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
  writeFileSync(join(dir, '.env.local'), 'FROM_LOCAL=secret-of-this-machine\n');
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

test('BLD-2 RUN-1 a package has no other files for Bun than the build found for Node', () => {
  const { exports, imports, bun } = withoutBun({
    bun: 'a field, not a condition',
    exports: { './server': { bun: './server.bun.js', node: { bun: './x.js', default: './server.node.js' } }, './bun': './bun.js', './list': [{ bun: './l.bun.js' }, './l.js'] },
    imports: { '#a': { bun: './a.bun.js', default: './a.js' } },
  });
  assert.deepEqual(exports, { './server': { node: { default: './server.node.js' } }, './bun': './bun.js', './list': [{}, './l.js'] });
  assert.deepEqual(imports, { '#a': { default: './a.js' } });
  assert.equal(bun, 'a field, not a condition');
  assert.equal(withoutBun({ name: 'x', exports: './x.js' }), undefined, 'nothing to change');
});

test('BLD-1 an unmodified app gives a manifest with every kind of output', { skip }, () => {
  assert.equal(basic.code, 0, basic.log);
  const m = JSON.parse(readFileSync(join(basic.out, 'next-rs-manifest.json'), 'utf8'));
  assert.equal(m.schemaVersion, 3);
  assert.equal(m.nextVersion, '16.5.3');
  const { outputs } = m;
  assert.deepEqual(outputs['/_next/image'], { type: 'image' });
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

test('BLD-2 the build says that it leaves out .env.local', { skip }, () => {
  assert.match(basic.log, /next-rs: \.env\.local is not part of the output/);
  assert.ok(!basic.log.includes('secret-of-this-machine'));
  assert.ok(!readdirSync(join(basic.out, 'files'), { recursive: true }).some((path) => path.endsWith('.env.local')));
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

test('BLD-3 middleware in Go is refused by name', () => {
  const none = { pages: [], pagesApi: [], appPages: [], appRoutes: [] };
  const found = (runtime) => unsupported({ outputs: { ...none, middleware: { runtime } } });
  assert.deepEqual(found('go'), ['proxy.go: is middleware in Go']);
  for (const runtime of ['nodejs', 'edge']) assert.deepEqual(found(runtime), []);
});

test('BLD-3 RTE-6 an address with a page in both folders is refused by name, with languages', () => {
  const app = (pathname) => ({ id: pathname, pathname, runtime: 'nodejs' });
  const found = (pages, appPages, prerenders = [], i18n = { locales: ['en', 'fr'], defaultLocale: 'en' }) => unsupported({
    outputs: { pages: pages.map(app), pagesApi: [], appPages: appPages.map(app), appRoutes: [], prerenders },
    config: { basePath: '', i18n },
  });
  const reason = (path) => `${path}: is a page of the app folder and, with i18n, of the pages folder`;
  assert.deepEqual(found(['/live', '/post/[id]'], ['/en/live', '/fr/post/[id]', '/still']), [reason('/en/live'), reason('/fr/post/[id]')]);
  assert.deepEqual(found(['/live'], ['/[lang]/live'], [{ pathname: '/fr/live', parentOutputId: '/[lang]/live' }]), [reason('/fr/live')]);
  assert.deepEqual(found(['/live', '/404', '/en/404'], ['/[lang]/live', '/en/other', '/404', '/_not-found']), []);
  // A page that the build made in a language has the language already.
  assert.deepEqual(found(['/en/about', '/fr/about'], ['/fr/en/about']), []);
  assert.deepEqual(found(['/en/about', '/fr/about'], ['/about']), [reason('/about')]);
  // The build made this page of `/only/[id]`.
  assert.deepEqual(found(['/only/[id]'], ['/fr/only/b'], [{ pathname: '/fr/only/b', parentOutputId: '/only/[id]' }]), [reason('/fr/only/b')]);
  assert.deepEqual(found(['/only/[id]'], ['/fr/only/c'], [{ pathname: '/fr/only/b', parentOutputId: '/only/[id]' }]), []);
  // Without languages the build itself refuses it.
  assert.deepEqual(found(['/live'], ['/en/live'], [], null), []);
});

test('RTE-1 a parameter from a condition has the name that next start gives it', () => {
  // `getSafeParamName` in shared/lib/router/utils/prepare-destination.ts: only the letters of the key.
  const rule = (has, destination) => {
    const routing = { beforeMiddleware: [], beforeFiles: [{ source: '/a', has, destination }], afterFiles: [], fallback: [], dynamicRoutes: [] };
    return routingRules(routing, {}).beforeFiles[0].destination;
  };
  const user = [{ type: 'header', key: 'x-user' }];
  assert.equal(rule(user, '/b?x-user=$x-user'), '/b?xuser=$xuser');
  // The build keeps the letters of the app here, and not in the condition.
  assert.equal(rule(user, '/b?X-User=$X-User'), '/b?xuser=$xuser');
  // The query of the app wins.
  assert.equal(rule(user, '/b?xuser=me&x-user=$x-user'), '/b?xuser=me');
  // No letters, no name.
  assert.equal(rule([{ type: 'query', key: '1' }], '/b?1=$1'), '/b');
  assert.equal(rule([{ type: 'query', key: 'id' }], '/b?id=$id'), '/b?id=$id');
  // A condition with a value names nothing by its key.
  assert.equal(rule([{ type: 'query', key: 'a1', value: 'x' }], '/b?a1=$a1'), '/b?a1=$a1');
  assert.equal(rule(undefined, '/b?x-user=1'), '/b?x-user=1');
});

test('RTE-1 the build says where a rule has a place for one value', () => {
  // `safeCompile` in shared/lib/router/utils/prepare-destination.ts throws when such a parameter has several.
  const single = (destination, key = 'tag', condition = {}) => {
    const has = [{ type: 'query', key, ...condition }];
    const routing = { beforeMiddleware: [], beforeFiles: [{ source: '/a', has, destination: '/b' }], afterFiles: [], fallback: [], dynamicRoutes: [] };
    return routingRules(routing, { beforeFiles: [{ source: '/a', has, destination }] }).beforeFiles[0].single;
  };
  assert.deepEqual(single('https://a.test:80/b/:tag'), ['tag']);
  assert.deepEqual(single('/b/:tag*?x=:tag'), ['tag']);
  assert.deepEqual(single('https://:tag.a.test/b'), ['tag']);
  assert.deepEqual(single('/b/:mytag', 'my-tag'), ['mytag']);
  for (const other of ['/b', '/b/:tag*', '/b/:tag+', '/b/:tags', '/b/:other']) assert.equal(single(other), undefined, other);
  // A pattern takes one value.
  assert.equal(single('/b/:tag', 'tag', { value: '(?<tag>.*)' }), undefined);
});

test('BLD-2 the files are copied from a folder that holds the app and what it traces', () => {
  const root = (outputFileTracingRoot) => rootOf({ repoRoot: '/work/repo', config: { outputFileTracingRoot } });
  assert.equal(root(undefined), '/work/repo');
  assert.equal(root('/work/repo/apps/web'), '/work/repo');
  assert.equal(root('/work'), '/work');
  assert.equal(root('/work/other'), '/work');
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
