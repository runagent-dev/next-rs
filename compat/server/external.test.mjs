// Rewrites to another server, of next.config and of middleware, against `next start`.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { gzipSync } from 'node:zlib';
import { compare } from './compare.mjs';
import { build, cleanup, fetchRaw, nextRs, nextRsServe, nextStart, skip } from './harness.mjs';

/** The other server. It says what it got, or misbehaves by the path. */
const upstream = createServer(async (req, res) => {
  const { pathname } = new URL(req.url, 'http://n');
  // It closes a connection that was idle, just as the next request comes.
  if (req.socket.wasUsed) return req.socket.destroy();
  req.socket.wasUsed = pathname === '/once';
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  if (pathname === '/never') return;
  if (pathname === '/close') return req.socket.destroy();
  if (pathname === '/half') {
    res.writeHead(200, { 'content-length': '100' });
    return res.write('half', () => req.socket.destroy());
  }
  if (pathname === '/parts') {
    res.setHeader('content-type', 'text/plain');
    for (const part of ['one ', 'two ', 'three']) {
      res.write(part);
      await sleep(600);
    }
    return res.end();
  }
  if (pathname === '/moved') return res.writeHead(302, { location: '/else', 'set-cookie': ['a=1', 'b=2; Path=/'] }).end('moved');
  if (pathname === '/gone') return res.writeHead(410, 'So Gone', { 'content-type': 'text/plain' }).end('x'.repeat(2000));
  if (pathname === '/none') return res.writeHead(204).end();
  if (pathname === '/gzip') return res.writeHead(200, { 'content-type': 'text/plain', 'content-encoding': 'gzip' }).end(gzipSync('packed '.repeat(500)));
  const text = JSON.stringify({ method: req.method, url: req.url, headers: Object.entries(req.headers).sort(), body: Buffer.concat(chunks).toString().slice(0, 100), length: Buffer.concat(chunks).length });
  res.writeHead(200, { 'content-type': 'application/json', 'x-up': 'yes', 'x-config': 'up', etag: '"up"', 'cache-control': 'max-age=5' }).end(text);
});
upstream.keepAliveTimeout = 2000;

const hostname = 'localhost';
let app;
let servers;
let env;
before(async () => {
  if (skip) return;
  await new Promise((resolve) => upstream.listen(0, '127.0.0.1', resolve));
  env = { UPSTREAM: `http://127.0.0.1:${upstream.address().port}` };
  app = await build('fixtures/apps/external', { env });
  servers = await Promise.all([nextStart(app, { hostname, env }), nextRs(app, { hostname, env })]);
});
after(async () => {
  await cleanup();
  upstream.closeAllConnections();
  upstream.close();
});

const text = { 'content-type': 'text/plain' };

/** Addresses whose rule has parameters that are absent, and that are there. */
const some = ['/x', '/x?a=1'];
const rests = { 'vendor-one': some, 'vendor-dot': ['', '?a=1', ...some], top: [...some, '/x/y'] };
for (const rule of ['vendor', 'vendor-in', 'inside', 'home', 'far', 'docs', 'docs-in', 'away', 'away-top']) rests[rule] = ['', '?a=1', ...some, '/x/y'];
const absent = Object.entries(rests).flatMap(([rule, all]) => all.map((rest) => `/${rule}${rest}`));
/**
 * All values of a repeated parameter in the path. Reviewed differences in what the client router hears of it: for
 * two values in the query `next start` says `onetwo`, and it does not encode a `?` in the path (decision 0005).
 */
const tags = ['', '?tag=', '?tag=one', '?tag=one&tag=two', '?tag=a%2Fb&x=1&tag=%241&tag=', '?tag=a%3Fb&tag=c'].flatMap((query) => ['/tags', '/tags-in'].map((path) => path + query));
/** Addresses whose rule changes the query. */
const queries = [
  ...['store', 'shop', 'shop-own/acme', 'shop-all'].flatMap((rule) => ['', '?a=1', '?tenant=other', '/x', '/x/y?tenant=other'].map((rest) => `/${rule}/acme${rest}`)),
  ...['', '?tag=', '?tag=one', '?tag=one&tag=two', '?tag=a%2Fb&x=1&tag=%241&tag=', '?tag=one&tag=one', '?tag=%2Fa%3Fb%3D1%26c%3D2%23d%25', '?tag=a%3Fb&tag=c'].flatMap((query) => ['/search', '/search-in', '/search-as'].map((path) => path + query)),
  // Reviewed difference: the `kept` of `/chain-in` alone (decision 0005).
  '/chain', '/chain-list', ...['/chain', '/chain-in', '/chain-list'].flatMap((path) => ['/a', '/a/b', '/a/b?path=c&z=1'].map((rest) => path + rest)),
  ...['', '/a', '/sale', '/men/sale', '/sale/men', '/men/sale?path=x'].map((rest) => `/pick${rest}`), '/note-as', '/note-slash', '/note.txt',
  ...['/sort', '/sort-as'].flatMap((path) => ['', '/a', '/a/b', '/a/b?path=c'].map((rest) => path + rest)),
  '/shop-two/end', '/shop-two/a/end', '/shop-two/a/b/end', '/shop-two/a/end/x', '/by-host', '/by-host?tenant=other', '/by-host/x', '/by-host-only', '/by-host-name', '/by-header', '/by-header/x',
  '/named/head', '/named/go/7', '/named/away', '/named/up', '/named/up/a/b?x=1', '/named/in', '/named/in/a?x=1', '/named/list/7?x=1', '/named/query/7?x=1', '/cookies/7',
  ...['choose', 'chosen'].flatMap((rule) => ['', '?product-id=22', '?product-id=22&productid=own'].map((query) => `/named/${rule}${query}`)),
  ...['help', 'learn'].flatMap((rule) => ['', '?a=1', '/x', '/x/y', '/x/y?path=z'].map((rest) => `/${rule}${rest}`)),
];

/** How many milliseconds a process and its children had a core: `utime` and `stime` in proc_pid_stat(5). */
function cpuTime(pid) {
  const fields = readFileSync(`/proc/${pid}/stat`, 'utf8').replace(/^.*\) /s, '').split(' ');
  const children = readdirSync(`/proc/${pid}/task`).flatMap((id) => readFileSync(`/proc/${pid}/task/${id}/children`, 'utf8').split(' ').filter(Boolean));
  return children.reduce((sum, child) => sum + cpuTime(child), (Number(fields[11]) + Number(fields[12])) * 10);
}

describe('rewrites to another server', { concurrency: 8 }, () => {
  test('RTE-6 the other server and the client see the same as with next start', { skip, concurrency: 8 }, async (t) => {
    const paths = [
      '/up/a/b', '/up/a/b?x=1&x=2&y=%20z&e=', '/up', '/up/', '/up/caf%C3%A9', '/up/a%2Fb', '/up/a%20b?q=caf%C3%A9+x&r=%26', '/up/%ff',
      '/user/7', '/user/7?id=8&z=1', '/user/a%26b', '/fixed/1', '/fixed/1/2/3?b=9', '/has?name=ann', '/has?name=a%2Fb', '/has?name=..',
      '/nothing', '/nothing/here?a=1', '/up/moved', '/up/gone', '/up/none', '/up/gzip', '/nowhere', '/up/close', '/_next/static/nope.js',
    ];
    await compare(t, app, servers, [
      ...paths.map((path) => ['GET', path]),
      ...['/a?x=1', '/moved', '/gone', '/none', '/gzip', '/close', '/a%20b?q=%26', '/a?q=a+b&r=caf%C3%A9&r=%2F&e=&flag', '/a?x=(1)*!~%27'].map((path) => ['GET', `/mw${path}`]),
      ...['/up/a', '/mw/a'].flatMap((path) => [
        ['GET', path, { 'x-forwarded-host': 'evil', 'x-middleware-next': '1', cookie: 'a=b; c=d', 'accept-encoding': 'gzip, br' }],
        ['HEAD', path], ['DELETE', path], ['OPTIONS', path], ['POST', path],
        ['POST', path, text, 'héllo'], ['PUT', path, text, 'x'.repeat(300_000)],
        ['PATCH', path, { ...text, 'transfer-encoding': 'chunked' }, 'no length'],
      ]),
      ['GET', '/mw/a', { 'x-hostless': '1' }],
      // The client router hears of a rewrite to the servers in `clientParamParsingOrigins`.
      ...['/up/a', '/up/a?x=1', '/user/7?z=1', '/has?name=ann', '/fallback/a', '/nothing/here?a=1', '/mw/a?x=1'].map((path) => ['GET', path, { rsc: '1' }]),
      // The other server sets cookies, and so does middleware.
      ['GET', '/up/moved', { 'x-session': '1' }],
      // Middleware changes the query, and then a rule of next.config sends it to the other server.
      ...['', '?own=a+b&src=x', '?src=a%2Fb'].flatMap((query) => [{}, { rsc: '1' }].map((headers) => ['GET', `/campaign${query}`, headers])),
      ['HEAD', '/up/gone'], ['GET', '/up/gone', { 'accept-encoding': 'gzip' }],
    ]);
  });

  test('RTE-1 RTE-6 a parameter that is absent takes its slash with it', { skip, concurrency: 8 }, async (t) => {
    const paths = absent;
    // Reviewed difference: for `/home` it tells the client router of an empty path. That is `/`, and we say so.
    await compare(t, app, servers, paths.flatMap((path) => [['GET', path], ...(/^\/home($|\?)/.test(path) ? [] : [['GET', path, { rsc: '1' }]])]));
    assert.equal((await fetchRaw(servers[1], '/home', { headers: { rsc: '1' } })).headers['x-nextjs-rewritten-path'][0], '/');
    // Reviewed differences: `next start` answers 500 for `:a?` in a destination when it is absent (it reads the `?`
    // as the start of the query), and redirects to an empty address, which a browser takes as the same page again.
    assert.equal(JSON.parse((await fetchRaw(servers[1], '/vendor-one')).body).url, '/app');
    assert.deepEqual((await fetchRaw(servers[1], '/top?a=1')).headers.location, ['/?a=1']);
  });

  test('RTE-1 RTE-6 the query of a rewrite depends on the parameters that the request has', { skip, concurrency: 8 }, async (t) => {
    const paths = queries;
    const headers = { host: 'acme.test', 'x-tenant': 'acme' };
    await compare(t, app, servers, tags.map((path) => ['GET', path, headers]));
    await compare(t, app, servers, paths.flatMap((path) => [headers, { ...headers, rsc: '1' }, { ...headers, cookie: 'beta=yes' }].map((sent) => ['GET', path, sent])));
  });

  for (const more of [{ LANGS: '1' }, { BASE: '/base', SLASH: '1' }, { LANGS: '1', BASE: '/base' }]) {
    test(`RTE-1 RTE-6 the same rules with ${Object.keys(more)}`, { skip, concurrency: 8 }, async (t) => {
      const own = { ...env, ...more };
      const prepare = (dir) => {
        mkdirSync(join(dir, 'pages/view'), { recursive: true });
        writeFileSync(join(dir, 'pages/view/[[...path]].jsx'), 'export default ({ all }) => <p>{all}</p>;\nexport const getServerSideProps = ({ params, query, locale }) => ({ props: { all: JSON.stringify([params ?? null, query, locale]) } });');
      };
      const dir = await build('fixtures/apps/external', { env: own, ...(more.LANGS && { prepare }) });
      const both = await Promise.all([nextStart(dir, { hostname, env: own }), nextRs(dir, { hostname, env: own })]);
      const headers = { host: 'acme.test', 'x-tenant': 'acme' };
      const slashed = (path) => path.replace(/(\?.*)?$/, (query) => `/${query}`).replace(/\/$|\/(?=\?)/, '/');
      const at = (path) => ['', ...(more.LANGS ? ['/fr'] : [])].map((locale) => `${more.BASE ?? ''}${locale}${more.SLASH ? slashed(path) : path}`);
      const ones = ['up', 'in', 'query', 'go', 'head'].map((rule) => `/one/${rule}?tag=one&tag=two`);
      await compare(t, dir, both, [...absent, ...queries, ...tags, ...ones].flatMap(at).map((path) => ['GET', path, headers]));
      // The headers of a rule come before the redirect to the address with a slash.
      if (more.SLASH) await compare(t, dir, both, ['/one/head?tag=one', '/one/head?tag=one&tag=two', '/cookies/7', '/one/go?tag=one', '/query'].map((path) => ['GET', more.BASE + path]));
    });
  }

  test('RTE-1 RTE-6 a repeated parameter does not fill the place of one value', { skip, concurrency: 8 }, async (t) => {
    const paths = [
      ...['up', 'in', 'query', 'go', 'head', 'heads'].flatMap((rule) => ['?tag=one', '?tag=one&tag=two', '?tag=&tag=', '?other=1'].map((query) => `/one/${rule}${query}`)),
      ...['list', 'lists'].flatMap((rule) => ['', '/a', '/a/b', '?tag=a'].map((rest) => `/one/${rule}${rest}`)),
    ];
    await compare(t, app, servers, paths.flatMap((path) => [['GET', path], ['POST', path, text, 'x'], ['GET', path, { rsc: '1' }]]));
  });

  test('RTE-1 a file has its address also with a slash at the end', { skip }, async (t) => {
    const own = { ...env, AS_IS: '1', CASE: '1' };
    const dir = await build('fixtures/apps/external', { env: own });
    const both = await Promise.all([nextStart(dir, { hostname, env: own }), nextRs(dir, { hostname, env: own })]);
    await compare(t, dir, both, ['/note.txt', '/note.txt/', '/note.txt/?a=1', '/note.txt//', '/none.txt/', '/query/', '/query/a/',
      // Of the rules, only those of `beforeFiles` do not look at the case with `caseSensitiveRoutes`.
      '/Note-As', '/CHAIN-list/a', '/Docs/a', '/QUERY/a', '/Nothing'].map((path) => ['GET', path]));
  });

  test('SEC-8 RTE-6 a long query costs little', { skip }, async (t) => {
    // As much as fits into the headers that Node takes: one name with many values, many values, and many names.
    const names = Array.from({ length: 2400 }, (_, i) => `k${i.toString(36)}`);
    const long = ['tag&'.repeat(3800), names.map((name) => `tag=${name}`).join('&').slice(0, 15_000), `tag=1&${names.join('=&')}`];
    const paths = long.flatMap((query) => ['/search', '/search-in', '/tags', '/up/a'].map((path) => `${path}?${query}`));
    await compare(t, app, servers, paths.map((path) => ['GET', path]));
    // A page of the app itself takes 1 to 2 s to render such a query, also with `next start`.
    for (const path of paths.filter((path) => !path.startsWith('/search-in'))) {
      // It is about 50 ms. It was 8000 ms when each value looked through all others. On a busy machine most of the time
      // is the wait for a free core, so there the time counts that the server and its worker had one. Other tests use
      // them too, so the fastest of some tries counts.
      let took = Infinity;
      for (let i = 0; i < 5 && took >= 1000; i += 1) {
        const cpu = cpuTime(servers[1].child.pid);
        const start = performance.now();
        await fetchRaw(servers[1], path);
        took = Math.min(took, Math.round(performance.now() - start), cpuTime(servers[1].child.pid) - cpu);
      }
      assert.ok(took < 1000, `${path.slice(0, 20)} took ${took} ms`);
    }
  });

  test('RTE-6 the client router hears of a rewrite of middleware only when the page is on this site', { skip, concurrency: 8 }, async (t) => {
    const far = { 'x-far': '1' };
    await compare(t, app, servers, ['/campaign', '/campaign?own=1', '/hop', '/hop?a=1'].flatMap((path) => [['GET', path, far], ['GET', path, { ...far, rsc: '1' }]]));
  });

  test('RTE-5 RTE-6 an answer streams, and only silence is too long', { skip }, async (t) => {
    const short = { ...env, SILENCE: '1200' };
    const dir = await build('fixtures/apps/external', { env: short });
    const both = await Promise.all([nextStart(dir, { hostname, env: short }), nextRs(dir, { hostname, env: short })]);
    const server = both[1];
    const chunks = [];
    // It takes longer than `proxyTimeout`.
    const { status } = await fetchRaw(server, '/up/parts', { onChunk: (chunk) => chunks.push(chunk) });
    assert.deepEqual([status, chunks], [200, ['one ', 'two ', 'three']]);
    const start = Date.now();
    assert.deepEqual([(await fetchRaw(server, '/up/never')).status, Date.now() - start < 5000], [500, true]);
    await compare(t, dir, both, [['GET', '/up/never']]);
  });

  test('SEC-3 RTE-6 a client cannot say where it comes from', { skip }, async () => {
    const { body } = await fetchRaw(servers[1], '/up/a', { headers: { 'x-forwarded-for': '9.9.9.9', 'x-forwarded-prefix': '/store', 'X-Forwarded-Any': '1', connection: 'x-hop', 'x-hop': '1', te: 'trailers' } });
    assert.deepEqual(JSON.parse(body).headers.map(([name]) => name), ['connection', 'host', 'x-forwarded-host']);
  });

  test('RTE-5 RTE-6 no request fails because the other server closed an idle connection', { skip }, async () => {
    for (const server of servers) {
      for (const method of ['GET', 'POST', 'POST', 'GET']) {
        const { status } = await fetchRaw(server, '/up/once', { method, headers: text, body: method === 'POST' ? 'x' : undefined });
        assert.equal(status, 200, `${method}\n${server.log}`);
      }
    }
  });

  test('RTE-5 RTE-6 a large body reaches the other server whole', { skip }, async () => {
    // Reviewed difference: `next start` cuts it off at `proxyClientMaxBodySize`, 10 MB.
    const body = 'x'.repeat(11 * 1024 * 1024);
    const answer = await fetchRaw(servers[1], '/up/a', { method: 'POST', headers: text, body });
    assert.deepEqual([answer.status, JSON.parse(answer.body).length], [200, body.length]);
  });

  test('RTE-6 the cookie of middleware reaches the client when a rule sends the request to another server', { skip }, async () => {
    // Reviewed difference: `next start` drops it when the other server sets none.
    const { headers } = await fetchRaw(servers[1], '/fixed/cookie', { headers: { 'x-session': '1' } });
    assert.deepEqual(headers['set-cookie'], ['session=new; Path=/']);
  });

  test('RTE-6 a broken answer does not look whole', { skip }, async () => {
    for (const server of servers) await assert.rejects(fetchRaw(server, '/up/half'), /aborted|ECONNRESET|hang up/);
  });

  test('RTE-6 a rewrite to another server does not wake the app', { skip }, async () => {
    const server = await nextRsServe([{ name: 'app', build: join(app, '.next-rs'), hosts: ['app.test'], env }]);
    const answers = await Promise.all(Array.from({ length: 50 }, () => fetchRaw(server, '/up/a')));
    assert.ok(answers.every((a) => a.status === 200 && JSON.parse(a.body).url === '/a'));
    assert.equal((await server.status()).apps[0].wakes, 0);
  });
});
