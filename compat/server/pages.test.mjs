// As responses.test.mjs, for apps with only the Pages Router. Each test has an app of its own.
import assert from 'node:assert/strict';
import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { after, describe, test } from 'node:test';
import { compare, methods } from './compare.mjs';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip } from './harness.mjs';

after(cleanup);

/** A base path and trailing slashes. */
const samePagesBase = [
  '/base/', '/base', '/', '/base/?a=1', '/base/about/', '/base/about', '/base/about/?x=1', '/base/post/a/b/', '/base/post/none/', '/base/home/ann/', '/base/home/ann/?a=1',
  '/base/old/', '/base/old', '/base/nope/', '/base/nope', '/nope', '/about/', '/base/404/', '/base/x.txt', '/x.txt', '/base/api/url/?q=1', '/base/api/url',
  '/base/_next/data/BUILD/index.json?a=1', '/base/_next/data/BUILD/post/a.json', '/base/_next/data/BUILD/nope.json', '/base/index/', '/base//about/', '/base/boom/', '/base/500/',
  '/base/p/a/', '/base/p/a/?id=zzz', '/base/p/%ff/', '/base/k/a/', '/base/k/b/?post-id=zzz', '/base/o/', '/base/o/x/y%20z/', '/base/any/', '/base/any/a/b/', '/base/home/caf%C3%A9/', '/b%61se/about/', '/b%61se/x.txt', '/base/%61bout/',
  '/base/_next/data/BUILD/post/none.json', '/base/_next/data/BUILD/kept/a.json', '/base/_next/data/BUILD/boom.json', '/base/markup/',
].map((path) => ['GET', path]);

describe('Pages Router apps', { concurrency: 3 }, () => {
  test('RTE-1 RTE-3 a Pages Router app with a base path equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-base');
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    await compare(t, app, servers, [...samePagesBase, ['POST', '/base/x.txt'], ['OPTIONS', '/base/x.txt']]);
    // The API route names a page, not an address: no redirect applies.
    for (const path of ['/kept/a', '/kept/a/', '/base/kept/a', '/base/kept/a/', '/kept/new', '/old', '/', '/base', '/nope', '/x.txt', '//kept/a']) {
      const [a, b] = await Promise.all(servers.map((s) => fetchRaw(s, `/base/api/refresh/?path=${path}`)));
      assert.deepEqual([b.status, b.body], [a.status, a.body], path);
    }
    // No worker writes the own pages for 404 and 500: they have no function.
    const errors = ['/base/nope/', '/base/404/', '/base/500/'];
    for (const path of ['/gone/deleted', '/gone/boom']) {
      const [a, b] = await Promise.all(servers.map((s) => fetchRaw(s, `/base/api/refresh/?path=${path}`)));
      assert.deepEqual([b.status, b.body], [a.status, a.body], path);
      await t.test(`after ${path}`, (t) => compare(t, app, servers, errors.map((path) => ['GET', path])));
    }
    await compare(t, app, servers, methods(errors));
  });

  test('BLD-1 RTE-3 an app of static pages, built by its own build script, equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-static');
    // `/made` exists only when the script of the app ran, not just `next build`.
    const paths = ['/', '/?a=1', '/made', '/word/a', '/word/%C3%A9', '/word/%2', '/word/%ff', '/word/%zz', '/word/a%', '/index', '/nope', '/boom', '/500', '/_next/static/nope.js', '/cdn/_next/static/nope.js', '/_next/static/service-worker/sw.js', '/_next/image?url=%2Fa.png&w=64&q=75'];
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    await compare(t, app, servers, paths.map((path) => ['GET', path]));
    assert.match((await fetchRaw(servers[1], '/made')).body, /made by the build script/);
  });

  test('RTE-3 CAC-1 custom error pages with data and paths with a timer equal next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-error');
    const paths = ['/', '/boom', '/500', '/_error', '/nope', '/isr/1', '/isr/%C3%A9%201', '/isr/2', '/_next/data/BUILD/isr/1.json', '/_next/data/BUILD/isr/%C3%A9%201.json', '/_next/data/BUILD/boom.json',
      '/boom?cache=1', '/boom?text=1', '/_next/data/BUILD/isr/none.json',
      '/index', '/index/about', '/index/live', '/index/index', '/index/index/about', '/index/index/live', '/_next/data/BUILD/index/live.json', '/_next/data/BUILD/index/index/live.json',
      // The text in brackets is the parameter. (`next start` fails with 500 for `[id]`, the name in the
      // route itself, which is no path of the page: 404 here.)
      '/isr/%5Bslug%5D', '/_next/data/BUILD/isr/%5Bslug%5D.json',
      '/index/made', '/_next/data/BUILD/index/made.json', '/_next/data/BUILD/index/index/made.json'];
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    // The page first, which its data then finds. At the same time, each server would have its own first one.
    const isData = (path) => path.startsWith('/_next/data/');
    await compare(t, app, servers, paths.filter((path) => !isData(path)).map((path) => ['GET', path]));
    await compare(t, app, servers, paths.filter(isData).map((path) => ['GET', path]));
    // Nothing is left to show. `next start` adds an ETag to the text.
    const [a, b] = await Promise.all(servers.map((s) => fetchRaw(s, '/boom?report=1')));
    assert.deepEqual([b.status, b.body, b.headers['content-type'], b.headers['cache-control']], [a.status, a.body, a.headers['content-type'], a.headers['cache-control']]);
  });

  const props = 'export default (props) => <p>{JSON.stringify(props)}</p>;\n';
  const inApp = 'export default async ({ params }) => <p>app {JSON.stringify(await params)}</p>;';
  const catchAll = {
    'a page with getServerSideProps': ['pages-static', { 'pages/[...slug].jsx': `${props}export const getServerSideProps = ({ params }) => ({ props: { params } });` }],
    'a page with getStaticProps': ['pages-static', { 'pages/[...slug].jsx': `${props}export const getStaticPaths = () => ({ paths: [], fallback: 'blocking' });\nexport const getStaticProps = ({ params }) => (params.slug[0] === '_next' ? { notFound: true } : { props: { params } });` }],
    'a page of the app folder': ['app-only', { 'app/[...slug]/page.jsx': inApp }],
    'both folders': ['app-only', { 'app/[...slug]/page.jsx': inApp, 'pages/old/[id].jsx': `${props}export const getServerSideProps = ({ params }) => ({ props: { params } });` }],
    'a base path': ['pages-base', { 'pages/[...slug].jsx': `${props}export const getServerSideProps = ({ params }) => ({ props: { params } });` }, '/base'],
    middleware: ['pages-static', { 'pages/[...slug].jsx': `${props}export const getServerSideProps = ({ params }) => ({ props: { params } });`, 'proxy.js': '' }],
  };
  for (const [name, [fixture, files, base = '']] of Object.entries(catchAll)) {
    test(`RTE-1 RTE-3 data of another build is not found with ${name} for all addresses`, { skip, concurrency: 8 }, async (t) => {
      const app = await build(`fixtures/apps/${fixture}`, {
        prepare(dir) {
          for (const [file, text] of Object.entries(files)) {
            mkdirSync(dirname(join(dir, file)), { recursive: true });
            if (file === 'proxy.js') cpSync('fixtures/apps/middleware/proxy.js', join(dir, file));
            else writeFileSync(join(dir, file), text);
          }
        },
      });
      const servers = await Promise.all([nextStart(app, { hostname: 'localhost' }), nextRs(app, { hostname: 'localhost' })]);
      const paths = ['/_next/data/OLD/foo.json', '/_next/data/OLD/a/b.json?x=1', '/_next/data/OLD/index.json', '/_next/data/OLD', '/_next/data/BUILD/foo', '/_next/data/BUILD', '/_next/data/OLD/foo',
        // Reviewed difference: a page of the app folder gets other parameters for data of this build (decision 0005).
        ...(files['app/[...slug]/page.jsx'] ? [] : ['/_next/data/BUILD/foo.json', '/foo'])];
      // The first request for a path makes its page (MISS), and the next ones find it (HIT). At the same time,
      // each server would have its own first one.
      if (paths.includes('/foo')) await compare(t, app, servers, [['GET', `${base}/foo`]]);
      await compare(t, app, servers, paths.map((path) => ['GET', base + path]));
      await compare(t, app, servers, paths.flatMap((path) => [['GET', base + path, { 'x-nextjs-data': '1' }], ['POST', base + path]]));
    });
  }

  test('RTE-3 the own page for errors shows also when nothing else renders', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-own-500');
    const paths = ['/', '/boom', '/?document=1', '/boom?document=1', '/boom?report=1', '/boom?cache=1', '/500'];
    await compare(t, app, await Promise.all([nextStart(app), nextRs(app)]), paths.map((path) => ['GET', path]));
  });

  test('CAC-1 no client gets a part of an error page while res.revalidate() replaces it', { skip }, async () => {
    const app = await build('fixtures/apps/pages-revalidate');
    // `path` shows the page, and `/api/refresh` with one of `named` makes it again. Two servers, because the
    // worker answers after the first time.
    for (const [mode, path, status, named] of [['gone', '/nope', 404, '/post/1'], ['', '/nope', 404, '/no-such-path'], ['', '/nope', 404, '/404'], ['throw', '/500', 500, '/post/1']]) {
      const server = await nextRs(app);
      await fetchRaw(server, `/api/set?mode=${mode}`);
      const seen = [await fetchRaw(server, path)];
      let done = false;
      const clients = Array.from({ length: 4 }, async () => {
        while (!done) seen.push(await fetchRaw(server, path));
      });
      await fetchRaw(server, `/api/refresh?path=${named}`);
      done = true;
      await Promise.all(clients);
      seen.push(await fetchRaw(server, path));
      const versions = new Map();
      for (const response of seen) {
        assert.equal(response.status, status);
        const [, at] = /t=(\d+);/.exec(response.body) ?? [];
        assert.ok(at && response.body.includes(`end=${at};`), `${path} ${named}: ${response.body.length} bytes`);
        versions.set(at, new Set(versions.get(at)).add(response.headers.etag?.[0]));
      }
      assert.ok(versions.size > 1, `${path} ${named}: no new version`);
      for (const [at, etags] of versions) assert.equal(etags.size, 1, `${path} ${named} ${at}: ${[...etags]}`);
      assert.equal(new Set([...versions.values()].flatMap((etags) => [...etags])).size, versions.size, `${path} ${named}: a new version with an old ETag`);
      await server.stop();
    }
  });

  test('CAC-1 a page is new soon after res.revalidate() failed, as in next start', { skip }, async (t) => {
    const app = await build('fixtures/apps/pages-revalidate');
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    const errors = ['/404', '/500', '/nope', '/_next/data/BUILD/404.json', '/_next/data/BUILD/500.json'];
    await compare(t, app, servers, [...errors, '/post/1'].flatMap((path) => [['GET', path], ['GET', path, { 'x-own-cache': '1' }]]));
    await compare(t, app, servers, methods(['/404', '/500']));
    const all = await Promise.all(servers.map(async (server) => {
      const get = async (path = '/post/2') => {
        const { status, headers, body } = await fetchRaw(server, path);
        return { status, cache: headers['cache-control'], at: /t=(\d+);/.exec(body)?.[1] };
      };
      const old = await get();
      await fetchRaw(server, '/api/set?mode=throw');
      const refused = (await fetchRaw(server, '/api/refresh?path=/post/2')).status;
      const failed = await get();
      await fetchRaw(server, '/api/set?mode=');
      let now = failed;
      for (let i = 0; i < 40 && now.at === old.at; i++) {
        await new Promise((resolve) => setTimeout(resolve, 250));
        now = await get();
      }
      // An unpublished page, and one that nobody asked about.
      await fetchRaw(server, '/api/set?mode=gone');
      const gone = [(await fetchRaw(server, '/api/refresh?path=/post/3')).status, (await get('/post/3')).status, (await get('/post/4')).status];
      // The worker answers for the pages for errors now.
      for (const path of ['/404', '/500']) await fetchRaw(server, `/api/refresh?path=${path}`);
      const id = readFileSync(join(app, '.next/BUILD_ID'), 'utf8');
      const after = await Promise.all(errors.flatMap((path) => [{}, { 'x-own-cache': '1' }].map(async (headers) => {
        const answer = await fetchRaw(server, path.replace('BUILD', id), { headers });
        return [path, answer.status, answer.headers['content-type'], answer.headers['cache-control']];
      })));
      return [old.cache, refused, failed.status, failed.cache, failed.at === old.at, now.status, now.at === old.at, gone, after];
    }));
    assert.deepEqual(all[1], all[0]);
    assert.equal(all[0][6], false);
  });
});
