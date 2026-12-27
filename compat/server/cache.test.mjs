// As responses.test.mjs, for apps that change how Next.js caches.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { after, describe, test } from 'node:test';
import { compare, methods } from './compare.mjs';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip, workers } from './harness.mjs';

after(cleanup);

describe('caches', { concurrency: 4 }, () => {
  test('RTE-7 CAC-1 an app with Cache Components equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/cache-components');
    const agents = ['Discordbot', 'discordbot', 'Mozilla/5.0 (compatible; bingbot/2.0; +http://www.bing.com/bingbot.htm)', 'Mozilla/5.0'];
    const rsc = { rsc: '1' };
    await compare(t, app, await Promise.all([nextStart(app), nextRs(app)]), [
      ...agents.map((agent) => ['GET', '/', { 'user-agent': agent }]),
      ...['/', '/two', '/partial', '/nope', '/500'].map((path) => ['GET', path]),
      ...['/', '/two'].map((path) => ['GET', `${path}?_rsc`, rsc]),
      // The build makes a shell for a language it knows, `/shop/en/[item]`. Each path only once, because
      // the first request changes what the next one gets, and these run at the same time.
      ...['/shop/en/1', '/shop/en/2', '/shop/de/2', '/shop/en/%5Bitem%5D'].map((path) => ['GET', path]),
      ...['/shop/en/3', '/shop/de/3'].map((path) => ['GET', `${path}?_rsc`, rsc]),
    ]);
  });

  test('CAC-2 what has a timer equals next start while it is new, and needs no worker', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/app-only', {
      prepare(folder) {
        const files = {
          'next.config.mjs': 'export default { expireTime: 7200 };',
          // Shorter than `expireTime`, the same, and longer.
          ...Object.fromEntries([3600, 7200, 9000].map((time) => [`app/timed/${time}/page.jsx`, `export const revalidate = ${time};\nexport default () => <p>{Date.now()}</p>;`])),
          'app/timed/route/route.js': "export const revalidate = 3600;\nexport const GET = () => Response.json({ at: Date.now() }, { status: 201, headers: { 'x-own': '1' } });",
          'app/timed/away/page.jsx': "import { redirect } from 'next/navigation';\nexport const revalidate = 3600;\nexport default () => redirect('/');",
          'app/timed/gone/page.jsx': "import { notFound } from 'next/navigation';\nexport const revalidate = 3600;\nexport default () => notFound();",
          'app/timed/of/[id]/page.jsx': "export const revalidate = 3600;\nexport const generateStaticParams = () => [{ id: 'a' }];\nexport default async ({ params }) => <p>{(await params).id} {Date.now()}</p>;",
        };
        for (const [file, text] of Object.entries(files)) {
          mkdirSync(dirname(join(folder, file)), { recursive: true });
          writeFileSync(join(folder, file), text);
        }
      },
    });
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    const paths = ['3600', '7200', '9000', 'route', 'away', 'gone', 'of/a'].map((name) => `/timed/${name}`);
    await compare(t, app, servers, paths.flatMap((path) => [['GET', path], ['HEAD', path], ['GET', `${path}?_rsc`, { rsc: '1' }]]));
    assert.deepEqual(await workers(servers[1]), []);
    await compare(t, app, servers, paths.map((path) => ['POST', path]));
  });

  test('CAC-1 a page that expires is not a file for ever', { skip }, async () => {
    const app = await build('fixtures/apps/cache-components');
    const { outputs } = JSON.parse(readFileSync(join(app, '.next-rs/next-rs-manifest.json'), 'utf8'));
    assert.ok(outputs['/two'].page);
    assert.equal(outputs['/expires'].page, undefined);
  });

  test('RTE-2 CAC-1 the not-found page of an app without the Pages Router', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/app-only');
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    await compare(t, app, servers, ['/', '/nope', '/404', '/500', '/_error', '/_not-found'].map((path) => ['GET', path]));
    await compare(t, app, servers, methods(['/404', '/500', '/nope']));
    // A Server Action on the page, with JavaScript and without.
    const form = (await fetchRaw(servers[1], '/nope')).body;
    const name = /name="(\$ACTION_ID_\w+)"/.exec(form)[1];
    const body = `--x\r\ncontent-disposition: form-data; name="${name}"\r\n\r\n\r\n--x--\r\n`;
    const [a, b] = await Promise.all(servers.map((s) => fetchRaw(s, '/nope', { method: 'POST', headers: { 'content-type': 'multipart/form-data; boundary=x' }, body })));
    assert.deepEqual([b.status, b.headers['set-cookie']], [a.status, a.headers['set-cookie']]);
    assert.match(String(b.headers['set-cookie']), /left=yes/);
    await compare(t, app, servers, [['POST', '/nope', { 'next-action': '0'.repeat(42), 'content-type': 'text/plain' }, '[]'], ['POST', '/nope']]);
    for (const server of servers) {
      const time = async () => /t=\d+/.exec((await fetchRaw(server, '/nope')).body)[0];
      const old = await time();
      assert.equal(await time(), old);
      assert.equal((await fetchRaw(server, '/revalidate', { method: 'POST' })).status, 200);
      assert.notEqual(await time(), old);
    }
  });

  test('CAC-1 the data of a page changes with its HTML when the cache is only in memory', { skip }, async () => {
    const app = await build('fixtures/apps/memory-cache');
    for (const server of await Promise.all([nextStart(app), nextRs(app)])) {
      const time = async (path) => /t=\d+/.exec((await fetchRaw(server, path, { headers: path === '/' ? {} : { rsc: '1' } })).body)[0];
      const old = await time('/?_rsc');
      assert.equal(await time('/'), old);
      assert.equal((await fetchRaw(server, '/api/refresh?path=/')).status, 200);
      assert.notEqual(await time('/'), old);
      assert.equal(await time('/?_rsc'), await time('/'));
    }
  });

  // Static pages, pages for each request, route handlers, and paths of a dynamic route.
  for (const kind of ['pages', 'dynamic', 'routes', 'slugs']) test(`RTE-1 RTE-3 an app without a pages folder has /404 and /500 of its own: ${kind}`, { skip, concurrency: 8 }, async (t) => {
    const app = await build(`fixtures/apps/app-status-${kind}`);
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    const paths = ['/404', '/500', '/nope'];
    const requests = [...paths.map((path) => ['GET', path]), ...paths.map((path) => ['GET', `${path}?_rsc`, { rsc: '1' }]),
      // Reviewed difference: methods other than GET for a path that a dynamic route does not list.
      ...methods(kind === 'slugs' ? ['/404', '/500'] : paths)];
    // Reviewed difference: `next start` never asks a handler at `/404` for an image. We do.
    const isReviewed = ([method, path, headers]) => kind === 'routes' && path === '/404' && ['GET', 'HEAD'].includes(method) && headers?.['sec-fetch-dest'] === 'image';
    await compare(t, app, servers, requests.filter((request) => !isReviewed(request)));
    // A page that fails to load: no cache may keep the answer, whatever the page for 500 allows.
    for (const headers of kind === 'pages' ? [{}, { rsc: '1' }] : []) {
      // `next start` adds an ETag to the text.
      const [a, b] = (await Promise.all(servers.map((s) => fetchRaw(s, '/load?_rsc', { headers })))).map((r) => [r.status, r.body, r.headers['content-type'], r.headers['cache-control']]);
      assert.deepEqual(b, a);
    }
  });

  test('RTE-1 RTE-3 an app with a pages folder has a dynamic route with the paths /404 and /500', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/both-status-slugs');
    const paths = ['/404', '/500', '/a', '/nope', '/old', '/load'];
    await compare(t, app, await Promise.all([nextStart(app), nextRs(app)]), [...paths.map((path) => ['GET', path]), ...methods(['/404', '/500'])]);
  });

  test('RTE-1 RTE-2 RTE-3 numbers as paths of a dynamic page are no pages for errors', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-status-ids');
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    // `/x/gone` last: the worker went round in circles.
    await compare(t, app, servers, [...['/404', '/500', '/1', '/nope', '/x/nope', '/x/boom', '/_next/data/BUILD/500.json', '/_next/data/BUILD/404.json'].map((path) => ['GET', path]), ...methods(['/404', '/500', '/1'])]);
    const [a, b] = await Promise.all(servers.map((s) => fetchRaw(s, '/x/gone', { signal: AbortSignal.timeout(10_000) })));
    assert.deepEqual([b.status, b.body], [a.status, a.body]);
  });

  test('RTE-2 the page for 404 of an app with both folders', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/both-own-404');
    await compare(t, app, await Promise.all([nextStart(app), nextRs(app)]), [...['/404', '/nope', '/500', '/old', '/_next/data/BUILD/404.json', '/_next/data/BUILD/nope.json'].map((path) => ['GET', path]), ...methods(['/404'])]);
  });

  test('CAC-1 a page of an app with its own cache handler is new after a revalidation', { skip }, async () => {
    const app = await build('fixtures/apps/cache-handler');
    for (const server of await Promise.all([nextStart(app), nextRs(app)])) {
      const times = () => Promise.all(['/', '/nope', '/404'].map(async (path) => /t=\d+/.exec((await fetchRaw(server, path)).body)[0]));
      const old = await times();
      assert.deepEqual(await times(), old);
      assert.equal((await fetchRaw(server, '/revalidate', { method: 'POST' })).status, 200);
      for (const [i, time] of (await times()).entries()) assert.notEqual(time, old[i], `${i}`);
    }
  });
});
