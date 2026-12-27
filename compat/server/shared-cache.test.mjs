// Apps that share their cache through Redis, with a handler of their own (CAC-4). Two servers for each side.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, describe, test } from 'node:test';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip } from './harness.mjs';
import { redis } from './redis.mjs';

after(cleanup);

/** Two servers with builds of their own, as on two machines, and one Redis. */
async function two(t, start, app) {
  const { socket } = await redis(t);
  const copies = [1, 2].map((n) => {
    // Only our build, and far from the packages of the app: it has to bring those of the handler.
    const other = start === nextRs ? mkdtempSync(join(tmpdir(), 'next-rs-test-')) : `${app}-${n}`;
    t.after(() => rmSync(other, { recursive: true, force: true }));
    const [from, to] = start === nextRs ? [join(app, '.next-rs'), join(other, '.next-rs')] : [app, other];
    cpSync(from, to, { recursive: true, verbatimSymlinks: true, preserveTimestamps: true });
    return other;
  });
  return Promise.all(copies.map((dir) => start(dir, { env: { REDIS_SOCKET: socket } })));
}

/** What a page shows: `page=1 posts=2`. */
async function shown(server, path, headers) {
  const { status, body } = await fetchRaw(server, headers ? `${path}?_rsc` : path, { headers });
  assert.equal(status, 200, `${path}\n${server.log}`);
  return /page=\d+( posts=\d+)?;|posts=\d+;/.exec(body.replaceAll('<!-- -->', ''))[0];
}

/** What a page shows after a refresh. Next.js calls the handler of the app after its answer (`pendingWaitUntil`). */
async function changed(server, path, old, message) {
  for (const end = Date.now() + 10_000; ; await new Promise((resolve) => setTimeout(resolve, 20))) {
    const now = await shown(server, path);
    if (now !== old) return now;
    assert.ok(Date.now() < end, message);
  }
}

const refresh = async (server, query) => assert.equal((await fetchRaw(server, `/api/refresh?${query}`, { method: 'POST' })).status, 200);

describe('a cache in Redis', { concurrency: 2 }, () => {
  test('CAC-4 a cacheHandler shares the pages and the data of two servers', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis');
    for (const start of [nextStart, nextRs]) {
      const [a, b] = await two(t, start, app);
      for (const [path, query] of [['/', 'tag=posts'], ['/data', 'tag=posts'], ['/timed', 'path=/timed']]) {
        // The first one fills the cache, and the second one finds it there.
        let last = await shown(a, path);
        assert.equal(await shown(b, path), last, `${start.name} ${path}: not shared`);
        for (const [from, to] of [[a, b], [b, a]]) {
          await refresh(from, query);
          const now = await changed(to, path, last, `${start.name} ${path}: the other server is still old`);
          assert.equal(await shown(from, path), now, `${start.name} ${path}: two versions`);
          if (path !== '/data') assert.equal(await shown(from, path, { rsc: '1' }), now, `${start.name} ${path}: the data`);
          last = now;
        }
      }
    }
  });

  test("CAC-4 cacheHandlers share the values of 'use cache' of two servers", { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        writeFileSync(join(dir, 'next.config.mjs'), "import { fileURLToPath } from 'node:url';\nexport default { cacheComponents: true, cacheHandlers: { default: fileURLToPath(new URL('./values.mjs', import.meta.url)) } };\n");
        rmSync(join(dir, 'app/timed'), { recursive: true });
        writeFileSync(join(dir, 'app/posts.js'), "import { cacheTag } from 'next/cache';\n\nexport async function posts() {\n  'use cache';\n  cacheTag('posts');\n  return Date.now();\n}\n");
        writeFileSync(join(dir, 'app/page.jsx'), "import { posts } from './posts';\nexport default async () => <p>{`posts=${await posts()};`}</p>;\n");
      },
    });
    for (const start of [nextStart, nextRs]) {
      const [a, b] = await two(t, start, app);
      let last = await shown(a, '/data');
      assert.equal(await shown(b, '/data'), last, `${start.name}: not shared`);
      for (const [from, to] of [[a, b], [b, a]]) {
        await refresh(from, 'tag=posts');
        const now = await changed(to, '/data', last, `${start.name}: the other server is still old`);
        assert.equal(await shown(from, '/data'), now, `${start.name}: two versions`);
        last = now;
      }
      // A static page is not one of these values. As under `next start`, the other server does not hear that it is old.
      const old = await shown(b, '/');
      await refresh(a, 'tag=posts');
      await changed(a, '/', old, start.name);
      assert.equal(await shown(b, '/'), old, start.name);
    }
  });
});
