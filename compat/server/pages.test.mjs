// As responses.test.mjs, for apps with only the Pages Router. Each test has an app of its own.
import assert from 'node:assert/strict';
import { after, describe, test } from 'node:test';
import { compare } from './compare.mjs';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip } from './harness.mjs';

after(cleanup);

/** A base path and trailing slashes. */
const samePagesBase = [
  '/base/', '/base', '/', '/base/?a=1', '/base/about/', '/base/about', '/base/about/?x=1', '/base/post/a/b/', '/base/post/none/', '/base/home/ann/', '/base/home/ann/?a=1',
  '/base/old/', '/base/old', '/base/nope/', '/base/nope', '/nope', '/about/', '/base/404/', '/base/x.txt', '/x.txt', '/base/api/url/?q=1', '/base/api/url',
  '/base/_next/data/BUILD/index.json?a=1', '/base/_next/data/BUILD/post/a.json', '/base/_next/data/BUILD/nope.json', '/base/index/', '/base//about/', '/base/boom/', '/base/500/', '/base/_next/data/BUILD/boom.json',
].map((path) => ['GET', path]);

describe('Pages Router apps', { concurrency: 3 }, () => {
  test('RTE-1 RTE-3 a Pages Router app with a base path equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-base');
    await compare(t, app, await Promise.all([nextStart(app), nextRs(app)]), samePagesBase);
  });

  test('BLD-1 RTE-3 an app of static pages, built by its own build script, equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-static');
    // `/made` exists only when the script of the app ran, not just `next build`.
    const paths = ['/', '/?a=1', '/made', '/index', '/nope', '/boom', '/500', '/_next/static/nope.js', '/cdn/_next/static/nope.js', '/_next/static/service-worker/sw.js'];
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    await compare(t, app, servers, paths.map((path) => ['GET', path]));
    assert.match((await fetchRaw(servers[1], '/made')).body, /made by the build script/);
  });

  test('RTE-3 CAC-1 custom error pages with data and paths with a timer equal next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-error');
    const paths = ['/', '/boom', '/500', '/_error', '/nope', '/isr/1', '/isr/%C3%A9%201', '/isr/2', '/_next/data/BUILD/isr/1.json', '/_next/data/BUILD/isr/%C3%A9%201.json', '/_next/data/BUILD/boom.json'];
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    await compare(t, app, servers, paths.map((path) => ['GET', path]));
  });
});
