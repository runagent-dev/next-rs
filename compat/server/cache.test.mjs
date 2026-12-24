// As responses.test.mjs, for apps that change how Next.js caches.
import assert from 'node:assert/strict';
import { after, describe, test } from 'node:test';
import { compare } from './compare.mjs';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip } from './harness.mjs';

after(cleanup);

describe('caches', { concurrency: 3 }, () => {
  test('RTE-7 CAC-1 an app with Cache Components equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/cache-components');
    const agents = ['Discordbot', 'discordbot', 'Mozilla/5.0 (compatible; bingbot/2.0; +http://www.bing.com/bingbot.htm)', 'Mozilla/5.0'];
    const rsc = { rsc: '1' };
    await compare(t, app, await Promise.all([nextStart(app), nextRs(app)]), [
      ...agents.map((agent) => ['GET', '/', { 'user-agent': agent }]),
      ...['/', '/two', '/partial', '/nope', '/500'].map((path) => ['GET', path]),
      ...['/', '/two'].map((path) => ['GET', `${path}?_rsc`, rsc]),
    ]);
  });

  test('RTE-2 CAC-1 the not-found page of an app without the Pages Router', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/app-only');
    const servers = await Promise.all([nextStart(app), nextRs(app)]);
    await compare(t, app, servers, ['/', '/nope', '/404', '/500', '/_error', '/_not-found'].map((path) => ['GET', path]));
    for (const server of servers) {
      const time = async () => /t=\d+/.exec((await fetchRaw(server, '/nope')).body)[0];
      const old = await time();
      assert.equal(await time(), old);
      assert.equal((await fetchRaw(server, '/revalidate', { method: 'POST' })).status, 200);
      assert.notEqual(await time(), old);
    }
  });

  test('CAC-1 a page of an app with its own cache handler is new after a revalidation', { skip }, async () => {
    const app = await build('fixtures/apps/cache-handler');
    for (const server of await Promise.all([nextStart(app), nextRs(app)])) {
      const time = async () => /t=\d+/.exec((await fetchRaw(server, '/')).body)[0];
      const old = await time();
      assert.equal(await time(), old);
      assert.equal((await fetchRaw(server, '/revalidate', { method: 'POST' })).status, 200);
      assert.notEqual(await time(), old);
    }
  });
});
