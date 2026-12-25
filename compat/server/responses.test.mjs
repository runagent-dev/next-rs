// The server against the real thing: the same requests to `next start` and to `next-rs start`, on
// one build of fixtures/apps/basic. A difference is a failure unless it is listed below.
import assert from 'node:assert/strict';
import { readFileSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { gunzipSync, inflateSync } from 'node:zlib';
import { after, before, test } from 'node:test';
import { assertSame, compare } from './compare.mjs';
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

const RSC = { rsc: '1' };
const same = [
  // Tier 0: files and prerenders.
  ['GET', '/'], ['HEAD', '/'], ['GET', '/?x=1'], ['GET', '/docs/a'], ['GET', '/plain'], ['HEAD', '/plain'], ['GET', '/old/1'],
  ['GET', '/hi.txt'], ['HEAD', '/hi.txt'], ['GET', '/deep/a%20b.svg'],
  ['GET', '/hi.txt', { range: 'bytes=1-2' }],
  ['GET', '/?_rsc', RSC], ['GET', '/docs/a?_rsc', RSC], ['GET', '/', RSC], ['GET', '/?_rsc=x&a=%20b', { ...RSC, 'next-router-prefetch': '1' }],
  ['GET', '/?_rsc=_i_aeImnuN6u1u1r', { ...RSC, 'next-router-prefetch': '1', 'next-router-segment-prefetch': '/_tree' }],
  // A build's version of a page that a timer revalidates.
  ['GET', '/isr'], ['GET', '/isr?_rsc', RSC], ['GET', '/cached'],
  // Names that need encoding, in the spelling of the browser and in others.
  ...['caf%C3%A9', 'caf%c3%a9', 'a%20b', '100%25', 'x%2Fy', 'x%2fy', 'none', 'x/y'].map((word) => ['GET', `/words/${word}`]),
  ['GET', '/words/a%20b?_rsc', RSC],
  // Files of the app folder.
  ['GET', '/favicon.ico'], ['GET', '/icon.svg'], ['GET', '/robots.txt'], ['HEAD', '/robots.txt'],
  // A client that comes from another page says so, and the hash covers it.
  ['GET', '/docs/a?_rsc=NEXT_URL_HASH', { ...RSC, 'next-url': '/' }], ['GET', '/dash?_rsc=NEXT_URL_HASH', { ...RSC, 'next-url': '/' }],
  ['GET', '/docs/a?_rsc=wrong', { ...RSC, 'next-url': '/' }],
  // Functions.
  ['GET', '/dash'], ['GET', '/dash', { cookie: 'user=ann', 'x-test': 'yes' }], ['HEAD', '/dash'], ['GET', '/dash?_rsc', RSC],
  ['GET', '/blog/a?x=1&x=2&y=%20z'], ['GET', '/blog/caf%C3%A9'], ['GET', '/blog/a%2Fb'], ['GET', '/docs/new'], ['GET', '/slow'],
  ['GET', '/missing'], ['POST', '/'],
  // What could be a Server Action reaches the page.
  ...['/docs/a', '/old/1', '/plain'].flatMap((path) => [
    ['POST', path, { 'content-type': 'application/x-www-form-urlencoded' }, 'a=1'],
    ['POST', path, { 'content-type': 'application/x-www-form-urlencoded;charset=UTF-8' }, 'a=1'],
  ]),
  ['POST', '/api/throws'], ['GET', '/throws'], ['GET', '/boom'], ['GET', '/_next/data/BUILD/boom.json'],
  ['GET', '/api/item/7?a=b'], ['GET', '/api/echo'], ['POST', '/api/echo', { 'content-type': 'text/plain' }, 'héllo'], ['PUT', '/api/echo?q=1', {}, 'x'], ['DELETE', '/api/echo'],
  ['GET', '/api/env'],
  ['GET', '/api/empty'], ['GET', '/api/empty', { 'accept-encoding': 'gzip' }],
  // Next.js keeps route parameters in the query under these names. From a client they mean nothing.
  ...['/api/item/1', '/blog/a', '/docs/other', '/docs/a', '/r/9'].map((path) => ['GET', `${path}?nxtPid=x&nxtIid=x&nxtPslug=x&nxtIslug=x&nextInternalLocale=x&a=1`]),
  // Pages Router.
  ['GET', '/old/4?nxtPid=x&nxtIid=x'], ['GET', '/api/hello', { 'transfer-encoding': 'chunked', 'content-type': 'text/plain' }, 'body of a GET'],
  ['GET', '/legacy?a=1'], ['GET', '/old/2'], ['GET', '/old/none'], ['GET', '/api/hello?a=1'], ['POST', '/api/hello', { 'content-type': 'application/json' }, '{"a":[1]}'],
  ['GET', '/_next/data/BUILD/legacy.json?a=1'], ['GET', '/_next/data/BUILD/old/1.json'], ['GET', '/_next/data/BUILD/old/3.json'],
  // Another spelling of a page would get past the rules for it. Only files have some.
  ...['/priv%61te', '/d%61sh', '/pl%61in', '/ap%69/echo', '/w%6Frds/a%20b', '/w%6Frds/caf%C3%A9', '/docs/%61', '/docs/%6Eew', '/favicon%2Eico', '/robots%2Etxt', '/hi%2Etxt', '/deep/%61%20b.svg', '/deep/a%2520b.svg',
    '/_next/data/BUILD/leg%61cy.json', '/_next/data/BUILD/old/%31.json', '/_next/d%61ta/BUILD/old/1.json'].map((path) => ['GET', path]),
  ['GET', '/private'], ['GET', '/private', { cookie: 'session=1' }],
  // The names that the build gives to RSC data are not addresses.
  ...['/private.rsc', '/dash.rsc', '/index.rsc', '/plain.rsc', '/legacy.rsc', '/api/echo.rsc', '/api/item/1.rsc', '/blog/x.rsc', '/files/b.rsc', '/old/1.rsc', '/docs/a.rsc'].map((path) => ['GET', `${path}?_rsc`]),
  // Conditions of next.config.
  ...['q=xadminx', 'q=a&q=admin', 'q=admin&q=a', 'q=admin&q=', 'q=', 'either=a', 'either=ax', 'either=xb', 'either=xa', 'any=1&any=', 'any='].map((query) => ['GET', `/api/item/1?${query}`]),
  ...['admin', 'xadmin'].flatMap((role) => [['GET', '/api/item/1', { 'x-role': role }], ['GET', '/api/item/1', { cookie: `role=${role}` }]]),
  ...['role=admin; role=b', 'role=b; role=admin', 'role=%61dmin', 'role = admin', 'role="admin"', 'role', 'role='].map((cookie) => ['GET', '/api/item/1', { cookie }]),
  ['GET', '/api/item/1', { cookie: ['a=1', 'role=admin'] }], ['GET', '/api/item/1', { 'x-role': ['admin', 'b'] }],
  ['GET', '/api/item/1', { host: 'xapp.test' }], ['GET', '/api/item/1', { host: 'APP.test:80' }],
  // What a rewrite does with the text of a request.
  ...['a', '../echo', '%252e%252e/echo', '..%5Cecho', '.%09./echo', '%23x', 'x%3Fq', 'a/b', 'caf%C3%A9', '%26a=b'].map((id) => ['GET', `/one?id=${id}`]),
  ...['/rest', '/rest/x', '/rest/x/y%20z/caf%C3%A9', '/rest/x?p=1', '/maybe/x', '/maybe/1/x', '/ask/a&b=c', '/ask/a+b', '/ask/caf%C3%A9', '/ask/%23'].map((path) => ['GET', path]),
  ...['/r/9?_rsc', '/r/9?_rsc&a=1', '/start?_rsc', '/ask/me?_rsc', '/start?_rsc=wrong'].map((path) => ['GET', path, RSC]),
  // Methods.
  ...['POST', 'PUT', 'DELETE', 'OPTIONS', 'HEAD'].flatMap((method) => ['/api/static', '/api/shared/a', '/docs/a', '/dash', '/plain', '/legacy'].map((path) => [method, path])),
  // Statuses of prerendered pages, and of their data.
  ...['/status/404', '/status/307'].flatMap((path) => [['GET', path], ['GET', `${path}?_rsc`, RSC]]),
  // The cookie of an older build.
  ...['/docs/a', '/old/1', '/robots.txt', '/plain'].map((path) => ['GET', path, { cookie: '__prerender_bypass=wrong' }]),
  ['GET', '/api/static'], ['GET', '/api/shared/a'], ['GET', '/manifest.webmanifest'], ['GET', '/linked.txt'], ['GET', '/api/latin'], ['GET', '/kept'], ['GET', '/_next/data/BUILD/kept.json'],
  // next.config.
  ['GET', '/go/5?a=1'], ['GET', '/r/9?a=1'], ['GET', '/start'], ['GET', '/many?a=0&c=4'],
  ...['/en/evil.test', '/en/evil.test?a=1', '/login?next=/evil.test', '/login?next=%5Cevil.test', '/login?next=a%3Fb%23c', '/tenant?tenant=evil.test/', '/tenant?tenant=a',
    '/search/hello%20world', '/search/caf%C3%A9?x=a%20b', '/search/a+b?q=1&r', '/search/a%26b', '/out/a%20b', '/out/x?q=x&b=c', '/go/a%20b?x=1&x=2&y', '/dash/?x=a%20b&y'].map((path) => ['GET', path]),
  ['GET', '/secure'], ['GET', '/dash', { 'x-maintenance': '1' }], ['GET', '/_next/data/BUILD/legacy.json', { 'x-maintenance': '1' }],
  ...['/by-user', '/by-user/own', '/by-user/of/7'].map((path) => ['GET', path, { 'x-user': 'ann' }]), ['GET', '/by-query?user1=ann'], ['GET', '/preload'],
  // The request keeps a parameter whose name the source has too.
  ['GET', '/maybe/x?a=hello'], ['GET', '/maybe/1/x?a=hello'], ['GET', '/rest?p=1'],
  // Letters outside ASCII in next.config.
  ...['/letters', '/letters/x', '/letters/%C3%A9?a=%C3%A9'].map((path) => ['GET', path]),
  // A cache must keep the page apart from the one that shows within /feed.
  ...['/photo', '/feed', '/to-photo'].flatMap((path) => [['GET', path], ['GET', path, { 'next-url': '/feed' }], ['GET', `${path}?_rsc`, RSC]]),
  // next.config against the headers of the server, for each kind of answer.
  ...['/', '/docs/a', '/isr', '/photo', '/plain', '/old/1', '/dash', '/hi.txt', '/nope', '/legacy', '/api/item/1', '/robots.txt'].map((path) => ['GET', path, { 'x-own-cache': '1' }]),
  ['GET', '/docs/a?_rsc', { ...RSC, 'x-own-cache': '1' }], ['GET', '/old/1', RSC], ['GET', '/old/1', { ...RSC, 'x-own-cache': '1' }],
  // Only `_rsc` itself is ours.
  ['GET', '/dash?_rscfoo=1&_rsc=bad&_rsc&a=1', RSC],
  ['GET', '/api/many-headers'],
  // The case of a page counts, that of a rule does not.
  ...['/BLOG/a', '/API/item/1', '/R/9', '/Docs/a', '/blog/A'].map((path) => ['GET', path]),
  // `.rsc` alone redirects nobody.
  ...['/blog/x.rsc', '/api/item/1.rsc', '/api/item/1.rsc?_rsc=x', '/files/b.rsc', '/docs/new.rsc'].map((path) => ['GET', path]), ['POST', '/api/item/1.rsc'],
  ['GET', '/static/old.txt'], ['GET', '/static/both.txt'],
  // Not found, and paths to clean.
  ['GET', '/nope'], ['HEAD', '/nope'], ['GET', '/404'], ['GET', '/500'], ['GET', '/_error'], ['GET', '/_not-found'],
  ...['/404', '/500', '/nope'].flatMap((path) => ['POST', 'OPTIONS', 'PUT'].map((method) => [method, path])), ['GET', '/404', { 'sec-fetch-dest': 'image' }],
  ['GET', '/_next/static/nope.js'], ['GET', '/nope.png', { 'sec-fetch-dest': 'image' }],
  ['GET', '/blog/%ff'], ['GET', '/old/%ff'],
  ['GET', '/dash/'], ['GET', '/dash/?a=1'], ['GET', '//dash?x=1'], ['GET', '/blog//a'], ['GET', '/%2e%2e/%2e%2e/etc/passwd'], ['GET', '/..%2f..%2fetc/passwd'],
];

test('RTE-1 RTE-2 RTE-3 responses equal those of next start', { skip, concurrency: 8 }, async (t) => {
  await compare(t, dir, [theirs, ours], same);
});

test('RTE-1 the data of a part of a page has no address', { skip }, async () => {
  const all = await Promise.all([theirs, ours].map((s) => fetchRaw(s, '/index.segments/_tree.segment.rsc?_rsc')));
  assert.deepEqual(all.map((r) => r.status), [404, 404]);
});

test('SEC-2 a tab in a redirect cannot name another server', { skip }, async () => {
  // Reviewed difference: `next start` sends the tab as it is. A browser drops it, and `//evil.test` is left.
  const answers = await Promise.all([theirs, ours].map((s) => fetchRaw(s, '/login?next=%09/evil.test')));
  assert.deepEqual(answers.map((a) => a.status), [307, 307]);
  assert.deepEqual(answers.flatMap((a) => a.headers.location), ['/\t/evil.test?next=%09%2Fevil.test', '/%09/evil.test?next=%09%2Fevil.test']);
});

test('RTE-1 a letter in the query of a redirect is encoded', { skip }, async () => {
  // Reviewed difference: `next start` sends `é` as one byte in Latin-1, which is no URL. (It fails for
  // letters that Latin-1 does not have.)
  const answers = await Promise.all([theirs, ours].map((s) => fetchRaw(s, '/letters-in-query')));
  assert.deepEqual(answers.map((a) => [a.status, ...a.headers.location]), [[307, '/dash?q=é'], [307, '/dash?q=%C3%A9']]);
});

test('SEC-2 a path from a client cannot send the secret of res.revalidate() to another server', { skip }, async (t) => {
  const seen = [];
  const other = createServer((req, res) => {
    seen.push(req.headers);
    res.end();
  }).listen(0, '127.0.0.1');
  t.after(() => other.close());
  await new Promise((resolve) => other.once('listening', resolve));
  for (const start of ['//', '/%5C', '/%09/']) {
    const path = `${start}127.0.0.1:${other.address().port}/x`;
    const [a, b] = await Promise.all([theirs, ours].map((s) => fetchRaw(s, `/api/refresh?path=${path}`)));
    assert.deepEqual([b.status, b.body], [a.status, a.body], path);
  }
  // A page behind a redirect can be made again.
  const answers = await Promise.all([theirs, ours].map((s) => fetchRaw(s, '/api/refresh?path=/private')));
  assert.deepEqual(answers[1].body, answers[0].body);
  assert.deepEqual(seen, []);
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
  // What the client prefers, and what it refuses.
  const accepted = ['deflate', 'deflate, identity;q=0', 'gzip;q=0, *', 'gzip;q=0, *;q=1', 'gzip;Q=0', '*', '*;q=0', 'identity, gzip', 'gzip, identity', 'gzip;q=0.5, identity;q=0.9', 'gzip;q=0.1, deflate;q=0.9', 'deflate, gzip;q=0', 'br', '', 'gzip;q=0.5;x=1', 'gzip ;q=0', 'identity;q=0.5, gzip;q=0.5', 'x-gzip'];
  await Promise.all(accepted.map(async (value) => {
    const [a, b] = await Promise.all([theirs, ours].map((s) => fetchRaw(s, src, { headers: { 'accept-encoding': value } })));
    assert.deepEqual([value, b.headers['content-encoding']], [value, a.headers['content-encoding']]);
  }));
  const deflated = await fetchRaw(ours, src, { headers: { 'accept-encoding': 'deflate' } });
  assert.equal(inflateSync(deflated.raw).toString(), (await fetchRaw(ours, src)).body);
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

test('CAC-1 a file that is not the one the client expects is 412', { skip }, async () => {
  const src = /\/_next\/static\/chunks\/[^"]+\.js/.exec((await fetchRaw(ours, '/')).body)[0];
  const { headers: { etag: [etag], 'last-modified': [date] } } = await fetchRaw(ours, '/hi.txt');
  const old = 'Thu, 01 Jan 2015 00:00:00 GMT';
  const cases = [
    ['/hi.txt', { 'if-match': '"other"' }], ['/hi.txt', { 'if-match': `"other", ${etag}` }], ['/hi.txt', { 'if-match': etag.replace('W/', '') }], ['/hi.txt', { 'if-match': '*' }],
    ['/hi.txt', { 'if-unmodified-since': old }], ['/hi.txt', { 'if-unmodified-since': date }], ['/hi.txt', { 'if-unmodified-since': 'never' }],
    ['/hi.txt', { 'if-match': '"other"', 'if-none-match': etag }], ['/hi.txt', { 'if-match': '"other"', range: 'bytes=0-1' }], [src, { 'if-match': '"other"' }],
  ];
  const all = await Promise.all(cases.map(async ([path, headers]) => {
    const pair = await Promise.all([theirs, ours].map((s) => fetchRaw(s, path, { headers })));
    // `next start` renders an error page around a 412.
    return pair.map((r) => [path, headers, r.status, r.headers['cache-control'], r.status !== 412 && r.headers.etag]);
  }));
  assert.deepEqual(all.map(([, b]) => b), all.map(([a]) => a));
  assert.ok(all.some(([a]) => a[2] === 412));
});

test('CAC-1 a hashed asset has the cache header of next.config, if any', { skip }, async () => {
  const src = /\/_next\/static\/chunks\/[^"]+\.js/.exec((await fetchRaw(ours, '/')).body)[0];
  const [a, b] = await Promise.all([theirs, ours].map((s) => fetchRaw(s, src, { headers: { 'x-own-cache': '1' } })));
  assertSame(b, a);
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

test('SEC-2 the app does not see our message to the worker in any form', { skip }, async () => {
  assert.doesNotMatch((await fetchRaw(ours, '/api/raw')).body, /x-next-rs/i);
  // A value with the name of the header is not the header.
  const { raw } = JSON.parse((await fetchRaw(ours, '/api/raw', { headers: { 'x-a': 'x-next-rs', 'x-b': 'b' } })).body);
  assert.deepEqual([raw[raw.indexOf('x-a') + 1], raw[raw.indexOf('x-b') + 1], raw.join().includes('"run"')], ['x-next-rs', 'b', false]);
});

test('SEC-2 SEC-3 a client cannot remove what the server adds', { skip }, async () => {
  const headers = { connection: 'close, x-forwarded-for, x-forwarded-host, host, x-next-rs' };
  const response = await fetchRaw(ours, '/api/echo', { headers });
  assert.equal(response.status, 201);
  const seen = JSON.parse(response.body).headers;
  assert.deepEqual([seen['x-forwarded-for'], seen['x-forwarded-host'], seen.host], ['127.0.0.1', 'app.test', 'app.test']);
});

test('SEC-8 the limit for headers is that of next start, whatever we add', { skip }, async () => {
  const cases = [['/r/9?q=', 12_000], ['/api/item/1?q=%22', 14_000], ['/?q=', 15_000], ['/?q=', 17_000], ['/r/9?q=', 17_000]];
  const all = await Promise.all(cases.map(async ([path, size]) => {
    const [a, b] = await Promise.all([theirs, ours].map((s) => fetchRaw(s, path + 'x'.repeat(size))));
    return [path, size, a.status, b.status];
  }));
  for (const [path, size, a, b] of all) assert.equal(b, a, `${path} ${size}`);
  const many = Object.fromEntries(Array.from({ length: 500 }, (_, i) => [`x-${i}`, '1']));
  assert.equal((await fetchRaw(ours, '/api/item/1', { headers: many })).status, 200);
});

test('SEC-5 only this user can reach the sockets of the worker', { skip }, async () => {
  const [pid] = await workers(ours);
  const socket = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0').find((a) => /http\.sock$/.test(a));
  assert.equal(statSync(join(socket, '..')).mode & 0o777, 0o700);
});
