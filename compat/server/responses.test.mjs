// The server against the real thing: the same requests to `next start` and to `next-rs start`, on
// one build of fixtures/apps/basic. A difference is a failure unless it is listed below.
import assert from 'node:assert/strict';
import { readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';
import { after, before, test } from 'node:test';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip, workers } from './harness.mjs';

let dir;
let theirs;
let ours;
before(async () => {
  if (skip) return;
  dir = await build('fixtures/apps/basic');
  [theirs, ours] = await Promise.all([nextStart(dir), nextRs(dir)]);
}, { timeout: 120_000 });
after(async () => {
  if (process.env.DEBUG) console.error(`next start:\n${theirs?.log}\nnext-rs:\n${ours?.log}`);
  await cleanup();
});

/** Reviewed differences. Each has a reason; anything else must be equal. */
const IGNORED_HEADERS = new Set([
  'date', // The time.
  'connection', 'keep-alive', 'transfer-encoding', // About one connection, not the response.
  'content-length', // We send it where next start sends chunks.
]);

function normalize(response) {
  const headers = {};
  for (const [name, values] of Object.entries(response.headers)) {
    if (IGNORED_HEADERS.has(name)) continue;
    // One list or several lines, repeated names: the same meaning (RFC 9110, 5.3). `next start`
    // sends x-nextjs-prerender twice.
    const list = name === 'set-cookie' ? values : values.flatMap((v) => (['vary', 'allow', 'x-nextjs-prerender'].includes(name) ? v.split(/,\s*/) : [v]));
    const set = [...new Set(list)];
    if (set.length > 0) headers[name] = set.sort();
  }
  // A random id for each render (`metadata.tsx`).
  const body = response.body.replace(/"[\w-]{21}([vm]\\*")/g, '"id$1');
  return { status: response.status, headers, body };
}

/** Equal, with a short message: a diff of two whole pages takes seconds and helps nobody. */
function assertSame(ours, theirs, name) {
  const [a, b] = [normalize(theirs), normalize(ours)];
  for (const header of IGNORED_FOR[name] ?? []) for (const r of [a, b]) delete r.headers[header];
  const lines = ({ status, headers }) => [`status: ${status}`, ...Object.entries(headers).map(([k, v]) => `${k}: ${v.join(', ')}`)];
  const [want, got] = [lines(a), lines(b)];
  const wrong = [...want.filter((l) => !got.includes(l)).map((l) => `- ${l}`), ...got.filter((l) => !want.includes(l)).map((l) => `+ ${l}`)];
  if (wrong.length > 0) assert.fail(`${name ?? ''} differs from next start (-):\n${wrong.join('\n')}`);
  if (a.body === b.body) return;
  let at = 0;
  while (a.body[at] === b.body[at]) at++;
  const near = (text) => JSON.stringify(text.slice(Math.max(0, at - 60), at + 100));
  assert.fail(`the bodies differ at ${at}:\nnext start: ${near(a.body)}\nnext-rs:    ${near(b.body)}`);
}

/** Reviewed differences of one request, by its method and path. */
const IGNORED_FOR = {
  // The router reads the stale time only from RSC data, and that comes from the function.
  ...Object.fromEntries(['GET /nope', 'HEAD /nope', 'GET /old/none', 'GET /500', 'GET /_error', 'GET /%2e%2e/%2e%2e/etc/passwd', 'GET /..%2f..%2fetc/passwd'].map((k) => [k, ['x-nextjs-stale-time']])),
  // An address that nobody uses. We send it as any other missing page.
  'GET /_not-found': ['x-nextjs-stale-time', 'cache-control'],
};

const RSC = { rsc: '1' };
const same = [
  // Tier 0: files and prerenders.
  ['GET', '/'], ['HEAD', '/'], ['GET', '/?x=1'], ['GET', '/docs/a'], ['GET', '/plain'], ['HEAD', '/plain'], ['GET', '/old/1'],
  ['GET', '/hi.txt'], ['HEAD', '/hi.txt'], ['GET', '/deep/a%20b.svg'],
  ['GET', '/hi.txt', { range: 'bytes=1-2' }],
  ['GET', '/?_rsc', RSC], ['GET', '/docs/a?_rsc', RSC], ['GET', '/', RSC], ['GET', '/?_rsc=x&a=%20b', { ...RSC, 'next-router-prefetch': '1' }],
  ['GET', '/?_rsc=_i_aeImnuN6u1u1r', { ...RSC, 'next-router-prefetch': '1', 'next-router-segment-prefetch': '/_tree' }],
  // Functions.
  ['GET', '/dash'], ['GET', '/dash', { cookie: 'user=ann', 'x-test': 'yes' }], ['HEAD', '/dash'], ['GET', '/dash?_rsc', RSC],
  ['GET', '/blog/a?x=1&x=2&y=%20z'], ['GET', '/blog/caf%C3%A9'], ['GET', '/blog/a%2Fb'], ['GET', '/docs/new'], ['GET', '/slow'],
  ['GET', '/missing'], ['POST', '/'],
  ['GET', '/api/item/7?a=b'], ['GET', '/api/echo'], ['POST', '/api/echo', { 'content-type': 'text/plain' }, 'héllo'], ['PUT', '/api/echo?q=1', {}, 'x'], ['DELETE', '/api/echo'],
  // Pages Router.
  ['GET', '/legacy?a=1'], ['GET', '/old/2'], ['GET', '/old/none'], ['GET', '/api/hello?a=1'], ['POST', '/api/hello', { 'content-type': 'application/json' }, '{"a":[1]}'],
  ['GET', '/_next/data/BUILD/legacy.json?a=1'], ['GET', '/_next/data/BUILD/old/1.json'], ['GET', '/_next/data/BUILD/old/3.json'],
  // next.config.
  ['GET', '/go/5?a=1'], ['GET', '/r/9?a=1'], ['GET', '/start'],
  // Not found, and paths to clean.
  ['GET', '/nope'], ['HEAD', '/nope'], ['GET', '/404'], ['GET', '/500'], ['GET', '/_error'], ['GET', '/_not-found'],
  ['GET', '/_next/static/nope.js'], ['GET', '/nope.png', { 'sec-fetch-dest': 'image' }],
  ['GET', '/dash/'], ['GET', '/dash/?a=1'], ['GET', '//dash?x=1'], ['GET', '/blog//a'], ['GET', '/%2e%2e/%2e%2e/etc/passwd'], ['GET', '/..%2f..%2fetc/passwd'],
];

/** The same for a Pages Router app with a base path and trailing slashes. */
const samePagesBase = [
  '/base/', '/base', '/', '/base/?a=1', '/base/about/', '/base/about', '/base/about/?x=1', '/base/post/a/b/', '/base/post/none/', '/base/home/ann/', '/base/home/ann/?a=1',
  '/base/old/', '/base/old', '/base/nope/', '/base/nope', '/nope', '/about/', '/base/404/', '/base/x.txt', '/x.txt', '/base/api/url/?q=1', '/base/api/url',
  '/base/_next/data/BUILD/index.json?a=1', '/base/_next/data/BUILD/post/a.json', '/base/_next/data/BUILD/nope.json', '/base/index/', '/base//about/',
].map((path) => ['GET', path]);

async function compare(t, app, [a, b], requests) {
  const buildId = readFileSync(join(app, '.next/BUILD_ID'), 'utf8');
  await Promise.all(requests.map(([method, path, headers = {}, body]) => {
    const name = `${method} ${path} ${Object.entries(headers).map((h) => h.join('=')).join(' ')}`.trim();
    return t.test(name, async () => {
      const target = path.replace('BUILD', buildId);
      const [wanted, got] = await Promise.all([a, b].map((s) => fetchRaw(s, target, { method, headers, body })));
      // The echo shows the port of each server.
      got.body = got.body.replaceAll(String(b.port), String(a.port));
      // Our connection to the worker is another one.
      wanted.body = wanted.body.replace('"connection":"close",', '');
      assertSame(got, wanted, `${method} ${path}`);
    });
  }));
}

test('RTE-1 RTE-2 RTE-3 responses equal those of next start', { skip, concurrency: 8 }, async (t) => {
  await compare(t, dir, [theirs, ours], same);
});

test('RTE-1 RTE-3 a Pages Router app with a base path equals next start', { skip, concurrency: 8 }, async (t) => {
  const app = await build('fixtures/apps/pages-base');
  await compare(t, app, await Promise.all([nextStart(app), nextRs(app)]), samePagesBase);
});

test('BLD-1 RTE-3 an app of static pages, built by its own build script, equals next start', { skip, concurrency: 8 }, async (t) => {
  const app = await build('fixtures/apps/pages-static');
  // `/made` exists only when the script of the app ran, not just `next build`.
  const paths = ['/', '/?a=1', '/made', '/index', '/nope'];
  const servers = await Promise.all([nextStart(app), nextRs(app)]);
  await compare(t, app, servers, paths.map((path) => ['GET', path]));
  assert.match((await fetchRaw(servers[1], '/made')).body, /made by the build script/);
});

test('RTE-2 a missing page as RSC data is the not-found page', { skip }, async () => {
  const [a, b] = await Promise.all([theirs, ours].map((s) => fetchRaw(s, '/nope?_rsc', { headers: RSC })));
  assert.deepEqual([b.status, b.headers['content-type'], b.headers['cache-control']], [a.status, a.headers['content-type'], a.headers['cache-control']]);
  // Not equal as text: the flags for prefetching differ, because the worker renders it.
  for (const { body } of [a, b]) assert.match(body, /custom not found/);
});

test('RTE-2 RTE-4 gzip for a client that accepts it, also while streaming', { skip }, async () => {
  const headers = { 'accept-encoding': 'gzip' };
  const src = /\/_next\/static\/chunks\/[^"]+\.js/.exec((await fetchRaw(ours, '/')).body)[0];
  for (const path of ['/', '/dash', '/hi.txt', '/api/item/1', '/nope', src]) {
    const [a, b, plain] = await Promise.all([fetchRaw(theirs, path, { headers }), fetchRaw(ours, path, { headers }), fetchRaw(ours, path)]);
    assert.deepEqual([b.headers['content-encoding'], b.headers.vary?.join(', ')], [a.headers['content-encoding'], a.headers.vary?.join(', ')], path);
    const text = b.headers['content-encoding'] ? gunzipSync(b.raw).toString() : b.body;
    if (path !== '/dash') assert.equal(text, plain.body, path);
  }
  const began = Date.now();
  const chunks = [];
  await fetchRaw(ours, '/slow', { headers, onChunk: () => chunks.push(Date.now() - began) });
  assert.ok(chunks.at(-1) - chunks[0] > 500, chunks.join());
});

test('CAC-1 a hashed asset is immutable, equal and answers 304', { skip }, async () => {
  const src = /\/_next\/static\/chunks\/[^"]+\.js/.exec((await fetchRaw(ours, '/')).body)[0];
  const [a, b] = await Promise.all([theirs, ours].map((s) => fetchRaw(s, src)));
  assert.equal(b.headers['cache-control'][0], 'public, max-age=31536000, immutable');
  assertSame(b, a);
  for (const path of [src, '/', '/hi.txt']) {
    const etag = (await fetchRaw(ours, path)).headers.etag[0];
    const again = await Promise.all([theirs, ours].map((s) => fetchRaw(s, path, { headers: { 'if-none-match': etag } })));
    assert.equal(again[1].status, 304);
    assertSame(again[1], again[0], path);
  }
});

test('BLD-3 image optimization says that it is missing', { skip }, async () => {
  const response = await fetchRaw(ours, '/_next/image?url=%2Fhi.txt&w=64&q=75');
  assert.equal(response.status, 501);
  assert.match(response.body, /images\.unoptimized/);
});

test('CAC-1 a range outside the file is 416 with its size', { skip }, async () => {
  const [a, b] = await Promise.all([theirs, ours].map((s) => fetchRaw(s, '/hi.txt', { headers: { range: 'bytes=99-' } })));
  // `next start` renders an error page around it.
  assert.deepEqual([b.status, b.headers['content-range'], b.headers['cache-control']], [a.status, a.headers['content-range'], a.headers['cache-control']]);
});

test('RTE-4 the first bytes arrive before a slow Suspense boundary', { skip }, async () => {
  const began = Date.now();
  const seen = [];
  await fetchRaw(ours, '/slow', { onChunk: (text) => seen.push([Date.now() - began, text]) });
  const at = (text) => seen.find(([, chunk]) => chunk.includes(text))[0];
  assert.ok(at('late content') - at('first content') > 500, JSON.stringify(seen.map(([ms]) => ms)));
});

test('RTE-5 the abort signal fires when the client disconnects', { skip }, async () => {
  const client = new AbortController();
  const hanging = fetchRaw(ours, '/api/hang', { signal: client.signal });
  const state = async (wanted) => {
    let body;
    for (let i = 0; i < 100; i++) {
      body = (await fetchRaw(ours, '/api/hang?state')).body;
      if (JSON.parse(body).state === wanted) return;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    assert.fail(`never ${wanted}: ${body}`);
  };
  await state('waiting');
  client.abort();
  await assert.rejects(hanging);
  await state('aborted');
});

test('RTE-2 a Server Action runs, and what it revalidates is new at once', { skip }, async () => {
  for (const server of [theirs, ours]) {
    const time = async () => /t=\d+/.exec((await fetchRaw(server, '/time')).body)[0];
    const old = await time();
    assert.equal(await time(), old);
    const page = (await fetchRaw(server, '/actions')).body;
    const field = /name="(\$ACTION_ID_[^"]+)"/.exec(page)[1];
    const form = new FormData();
    form.set(field, '');
    form.set('name', 'zoe');
    const encoded = new Response(form);
    const done = await fetchRaw(server, '/actions', {
      method: 'POST',
      headers: { 'content-type': encoded.headers.get('content-type'), origin: 'http://app.test' },
      body: Buffer.from(await encoded.arrayBuffer()),
    });
    assert.equal(done.status, 303);
    assert.equal(done.headers.location[0], '/dash');
    assert.match(done.headers['set-cookie'][0], /^user=zoe/);
    const now = await time();
    assert.notEqual(now, old);
    assert.equal(await time(), now);
  }
});

test('SEC-2 a client cannot send internal headers', { skip }, async () => {
  const headers = { 'X-Matched-Path': '/dash', 'Next-Resume': '1', 'X-Middleware-Next': '1', 'X-Next-RS': '%7B%7D', 'x-ok': '1' };
  const seen = JSON.parse((await fetchRaw(ours, '/api/echo', { headers })).body).headers;
  assert.equal(seen['x-ok'], '1');
  for (const name of ['x-matched-path', 'next-resume', 'x-middleware-next', 'x-next-rs']) assert.equal(seen[name], undefined, name);
});

test('SEC-3 forwarded headers count only from a trusted proxy', { skip }, async () => {
  const headers = { 'x-forwarded-host': 'evil.test', 'x-forwarded-proto': 'https' };
  const echo = async (server) => JSON.parse((await fetchRaw(server, '/api/echo', { headers })).body).headers;
  assert.equal((await echo(ours))['x-forwarded-host'], 'app.test');
  const trusting = await nextRs(dir, { args: ['--trusted-proxy', '127.0.0.0/8'] });
  assert.equal((await echo(trusting))['x-forwarded-host'], 'evil.test');
});

test('SEC-5 only this user can reach the sockets of the worker', { skip }, async () => {
  const [pid] = await workers(ours);
  const socket = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0').find((a) => /http-\d+\.sock$/.test(a));
  assert.equal(statSync(join(socket, '..')).mode & 0o777, 0o700);
});
