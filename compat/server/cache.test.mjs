// As responses.test.mjs, for apps that change how Next.js caches.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, describe, test } from 'node:test';
import { compare, methods } from './compare.mjs';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip } from './harness.mjs';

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

  test('RTE-1 RTE-3 an app has pages of its own at /404 and /500', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/app-status-pages');
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    const paths = ['/404', '/500', '/nope'];
    await compare(t, app, servers, [...paths.map((path) => ['GET', path]), ...paths.map((path) => ['GET', `${path}?_rsc`, { rsc: '1' }]), ...methods(paths)]);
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
