// Apps that share their cache through Redis: with a handler of their own (CAC-4, two servers for each side), and
// with the extra `redis` of next-rs (CAC-8). And `next-rs purge` (CAC-9). Next.js has nothing like that one, so there the tests say what is right.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { connect, createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { createRequire } from 'node:module';
import { promisify } from 'node:util';
import { binary, build, cleanup, fetchRaw, nextRs, nextRsServe, nextStart, root, skip } from './harness.mjs';
import { client, redis } from './redis.mjs';

after(cleanup);

/** A build of its own, as on another machine. With `times: false` its files are as new as the copy. */
function copy(t, start, app, name, { times = true } = {}) {
  // Only our build, and far from the packages of the app: it has to bring those of the handler.
  const other = start === nextRs ? mkdtempSync(join(tmpdir(), 'next-rs-test-')) : `${app}-${name}`;
  t.after(() => rmSync(other, { recursive: true, force: true }));
  const [from, to] = start === nextRs ? [join(app, '.next-rs'), join(other, '.next-rs')] : [app, other];
  cpSync(from, to, { recursive: true, verbatimSymlinks: true, preserveTimestamps: times });
  return other;
}

/** Two servers and one Redis. */
async function two(t, start, app) {
  const { socket } = await redis(t);
  return Promise.all([1, 2].map((n) => start(copy(t, start, app, n), { env: { REDIS_SOCKET: socket } })));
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

/** The app without a handler, with a page that only `res.revalidate()` changes. */
const plain = (config) => ({
  prepare(dir) {
    writeFileSync(join(dir, 'next.config.mjs'), `export default ${JSON.stringify(config)};\n`);
    mkdirSync(join(dir, 'pages/api'), { recursive: true });
    writeFileSync(join(dir, 'pages/made.jsx'), 'export const getStaticProps = () => ({ props: { made: Date.now() } });\nexport default ({ made }) => <p>{`page=${made};`}</p>;\n');
    writeFileSync(join(dir, 'pages/gone.jsx'), 'export const getStaticProps = () => ({ notFound: true, revalidate: 1 });\nexport default () => null;\n');
    writeFileSync(join(dir, 'pages/api/made.js'), "export default async (req, res) => {\n  await res.revalidate('/made');\n  res.end('done');\n};\n");
    if (!config.cacheComponents) return;
    rmSync(join(dir, 'app/timed'), { recursive: true });
    writeFileSync(join(dir, 'app/posts.js'), "import { cacheTag } from 'next/cache';\n\nexport async function posts() {\n  'use cache';\n  cacheTag('posts');\n  return Date.now();\n}\n");
    writeFileSync(join(dir, 'app/page.jsx'), "import { posts } from './posts';\nexport default async () => <p>{`posts=${await posts()};`}</p>;\n");
  },
});
const withRedis = ({ socket }) => ({ env: { NEXT_RS_REDIS: `unix://${socket}` } });
const refreshMade = async (server) => assert.equal((await fetchRaw(server, '/api/made')).status, 200);

/** A way to Redis for one server, which can be closed. */
async function wayTo(t, store) {
  const folder = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
  const socket = join(folder, 'way.sock');
  const ends = new Set();
  let isClosed = false;
  const between = createServer((from) => {
    if (isClosed) return from.destroy();
    const to = connect(store.socket);
    for (const [one, other] of [[from, to], [to, from]]) {
      ends.add(one);
      one.on('error', () => {}).on('close', () => (ends.delete(one), other.destroy())).pipe(other);
    }
  });
  await new Promise((resolve) => between.listen(socket, resolve));
  const cut = () => ends.forEach((end) => end.destroy());
  t.after(() => {
    between.close();
    cut();
    rmSync(folder, { recursive: true, force: true });
  });
  return {
    socket,
    async close(server) {
      isClosed = true;
      cut();
      for (const end = Date.now() + 10_000; !/Redis does not work/.test(server.log); await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, server.log);
    },
    open: () => (isClosed = false),
  };
}

/** Each path with what refreshes it. */
const ways = (paths) => [['/', 'tag=posts'], ['/data', 'tag=posts'], ['/timed', 'path=/timed'], ['/made']]
  .filter(([path]) => paths.includes(path))
  .map(([path, query]) => [path, (server) => (query ? refresh(server, query) : refreshMade(server))]);

/** A post that was a draft during the build, so its page is one of `notFoundRoutes`. It is there with the file `POST`. */
const draft = {
  prepare(dir) {
    plain({}).prepare(dir);
    mkdirSync(join(dir, 'pages/post'), { recursive: true });
    writeFileSync(join(dir, 'pages/post/[id].jsx'), "import { existsSync } from 'node:fs';\n\nexport const getStaticPaths = () => ({ paths: ['/post/1', '/post/2'], fallback: 'blocking' });\nexport const getStaticProps = () => (process.env.POST && existsSync(process.env.POST) ? { props: { made: Date.now() } } : { notFound: true });\nexport default ({ made }) => <p>{`page=${made};`}</p>;\n");
    writeFileSync(join(dir, 'pages/api/post.js'), "export default async (req, res) => {\n  await res.revalidate('/post/1');\n  res.end('done');\n};\n");
  },
};
/** The status of a page and what it shows. */
const post = async (server, path = '/post/1') => {
  const { status, body } = await fetchRaw(server, path);
  return `${status} ${/page=\d+/.exec(body.replaceAll('<!-- -->', ''))?.[0] ?? /"made":\d+/.exec(body)?.[0] ?? ''}`;
};

describe('the extra redis', { concurrency: 3 }, () => {
  for (const [name, config, paths] of [
    ['pages and data', {}, ['/', '/data', '/timed', '/made']],
    ['pages and data without memory', { cacheMaxMemorySize: 0 }, ['/', '/data', '/timed', '/made']],
    ["the values of 'use cache'", { cacheComponents: true }, ['/', '/data', '/made']],
    ["the values of 'use cache' without memory", { cacheComponents: true, cacheMaxMemorySize: 0 }, ['/', '/data', '/made']],
  ]) {
    test(`CAC-8 two servers show the same after a revalidation: ${name}`, { skip }, async (t) => {
      const app = await build('fixtures/apps/cache-redis', plain(config));
      const store = await redis(t);
      const [a, b] = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
      const raw = await client(t, store);
      /** Next.js answers before it stores the value (`pendingRevalidates` in web/spec-extension/unstable-cache.ts). */
      const isShared = async (text) => {
        const [time] = /\d+(?=;)/.exec(text);
        for (const end = Date.now() + 10_000; ; await new Promise((resolve) => setTimeout(resolve, 10))) {
          const entries = (await raw.keys('*')).filter((key) => !key.endsWith(':news')).map((key) => raw.hGet(key, 'value'));
          if ((await Promise.all(entries)).some((value) => value?.includes(time))) return;
          assert.ok(Date.now() < end, `${text} is not in Redis`);
        }
      };
      const now = {};
      for (const [path, renew] of ways(paths)) {
        let last = await shown(a, path);
        assert.equal(await shown(b, path), last, `${path}: not shared`);
        for (const [from, to] of [[a, b], [b, a], [b, a]]) {
          await renew(from);
          // Its own visitors see it at once, as under `next start`.
          const own = await shown(from, path);
          assert.notEqual(own, last, `${path}: the server itself is still old`);
          await isShared(own);
          last = await changed(to, path, last, `${path}: the other server is still old`);
          assert.equal(last, own, `${path}: two versions`);
        }
        now[path] = last;
      }
      // Of the path, not of a tag that the data has itself.
      const old = await shown(a, '/data');
      await refresh(a, 'path=/data');
      assert.notEqual(await shown(a, '/data'), old, 'revalidatePath');
      await changed(b, '/data', old, 'revalidatePath: the other server is still old');
      // A server that starts later, on a machine where the files of the build look newer than all of this.
      const c = await nextRs(copy(t, nextRs, app, 3, { times: false }), withRedis(store));
      for (const path of paths) assert.equal(await shown(c, path), await shown(a, path), `${path}: a new server is old`);
      assert.doesNotMatch(a.log + b.log + c.log, /error|redis/i);
    });
  }

  test('CAC-8 without Redis the app still answers, and the servers agree when it is back', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({}));
    const store = await redis(t);
    const [a, b] = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
    const old = {};
    for (const [path] of ways(['/', '/data', '/timed', '/made'])) old[path] = await shown(b, path);
    await store.stop();
    // One that starts now does not wait for it.
    const c = await nextRs(copy(t, nextRs, app, 3), withRedis(store));
    for (const [path, renew] of ways(['/', '/data', '/timed', '/made'])) {
      await renew(a);
      await changed(a, path, old[path], `${path}: old on the server that made it again`);
      for (const server of [b, c]) await shown(server, path);
    }
    for (const { log } of [a, b, c]) assert.equal(log.match(/Redis/g)?.length, 1, log);
    // It comes back empty.
    await store.start();
    for (const path of ['/', '/data', '/timed', '/made']) for (const server of [b, c]) await changed(server, path, old[path], `${path}: did not hear of it`);
    // And from now on they share again.
    await refresh(c, 'tag=posts');
    const last = await shown(c, '/');
    for (const server of [a, b]) {
      for (const end = Date.now() + 10_000; (await shown(server, '/')) !== last; await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, 'does not share again');
    }
  });

  test('CAC-8 without memory and without Redis a page is still made only once', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({ cacheMaxMemorySize: 0 }));
    const store = await redis(t);
    const server = await nextRs(copy(t, nextRs, app, 1), withRedis(store));
    await store.stop();
    for (const [path, renew] of ways(['/', '/data', '/timed', '/made'])) {
      await renew(server);
      const seen = new Set();
      for (let i = 0; i < 10; i++) seen.add(await shown(server, path));
      // `unstable_cache` answers before it stores the value, and this page has a timer.
      assert.ok(seen.size <= (path === '/made' ? 1 : 3), `${path}: ${[...seen]}`);
    }
  });

  test('CAC-8 a visit while a page is written does not share a part of it', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain({ cacheMaxMemorySize: 0 }).prepare(dir);
        writeFileSync(join(dir, 'pages/made.jsx'), "export const getStaticProps = () => ({ props: { made: Date.now() } });\nexport default ({ made }) => <><p>{`page=${made};`}</p><i>{'x'.repeat(20_000)}</i><b>the end</b></>;\n");
      },
    });
    const store = await redis(t);
    const both = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
    let isOver = false;
    let visits = 0;
    const visitors = Array.from({ length: 6 }, async (_, n) => {
      while (!isOver) {
        const { status, body } = await fetchRaw(both[n % 2], '/made');
        visits++;
        assert.ok(status === 200 && body.includes('the end'), `${status} with ${body.length} bytes`);
      }
    });
    const rounds = async () => {
      for (let round = 0; round < 25; round++) {
        const old = await shown(both[1], '/made');
        await refreshMade(both[0]);
        const now = await shown(both[0], '/made');
        assert.notEqual(now, old, 'the server itself is still old');
        assert.equal(await changed(both[1], '/made', old, 'the other server is still old'), now);
      }
    };
    try {
      await Promise.race([rounds(), Promise.all(visitors)]);
    } finally {
      isOver = true;
      await Promise.allSettled(visitors);
    }
    assert.ok(visits > 100, `${visits} visits`);
  });

  for (const [name, config] of [['page', {}], ["value of 'use cache'", { cacheComponents: true }]]) test(`CAC-8 a ${name} that became too large for the memory is new everywhere`, { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain({ ...config, cacheMaxMemorySize: 50_000 }).prepare(dir);
        // Small in the build and large later.
        const size = "process.env.NEXT_PHASE === 'phase-production-build' ? 1 : 60_000";
        writeFileSync(join(dir, 'pages/made.jsx'), `export const getStaticProps = () => ({ props: { made: Date.now(), text: 'x'.repeat(${size}) } });\nexport default ({ made, text }) => <><p>{\`page=\${made};\`}</p><i>{text}</i></>;\n`);
        if (!config.cacheComponents) return;
        writeFileSync(join(dir, 'app/posts.js'), `export async function posts() {\n  'use cache';\n  return Date.now() + ';' + 'x'.repeat(${size});\n}\n`);
        writeFileSync(join(dir, 'pages/api/made.js'), "export default async (req, res) => {\n  await res.revalidate('/');\n  res.end('done');\n};\n");
      },
    });
    const store = await redis(t);
    const [a, b] = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
    for (const path of config.cacheComponents ? ['/', '/data'] : ['/made']) {
      let last = await shown(a, path);
      assert.equal(await shown(b, path), last);
      for (const [from, to] of [[a, b], [b, a], [a, b]]) {
        await refreshMade(from);
        const now = await shown(from, path);
        assert.notEqual(now, last, `${path}: the server itself is still old`);
        assert.equal(await changed(to, path, last, `${path}: the other server is still old`), now);
        for (const server of [from, to]) assert.equal(await shown(server, path), now, `${path}: the old one came back`);
        last = now;
      }
    }
  });

  test('CAC-8 a server that cannot write to its folder still shares what it makes', { skip: skip || (process.getuid() === 0 && 'root can write everywhere') }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({}));
    const store = await redis(t);
    const dirs = [1, 2].map((n) => copy(t, nextRs, app, n));
    const rights = (mode) => Promise.all(dirs.map((dir) => promisify(execFile)('chmod', ['-R', mode, join(dir, '.next-rs')])));
    await rights('a-w');
    try {
      const [a, b] = await Promise.all(dirs.map((dir) => nextRs(dir, withRedis(store))));
      const old = await shown(b, '/made');
      await refreshMade(a);
      // Before anybody visits the page on the first one, which would share it too.
      const now = await changed(b, '/made', old, 'the other server is still old');
      assert.equal(await shown(a, '/made'), now);
    } finally {
      await rights('u+w');
    }
  });

  for (const [name, config] of [['', {}], [', also without memory', { cacheMaxMemorySize: 0 }]]) test(`CAC-8 an app that does not want its pages on disk shares them, and the build stays as it is${name}`, { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({ ...config, experimental: { isrFlushToDisk: false } }));
    const store = await redis(t);
    const dirs = [1, 2].map((n) => copy(t, nextRs, app, n));
    const pages = (dir) => {
      const files = readdirSync(join(dir, '.next-rs'), { recursive: true }).filter((file) => /made\.(html|json|meta)$/.test(file)).sort();
      return files.map((file) => [file, readFileSync(join(dir, '.next-rs', file), 'utf8')]);
    };
    const built = pages(app);
    assert.ok(built.length >= 3);
    const [a, b] = await Promise.all(dirs.map((dir) => nextRs(dir, withRedis(store))));
    let last = await shown(b, '/made');
    for (let round = 0; round < 3; round++) {
      await refreshMade(a);
      const now = await changed(b, '/made', last, `round ${round}: the other server is still old`);
      assert.equal(await shown(a, '/made'), now);
      last = now;
    }
    await Promise.all([a.stop(), b.stop()]);
    for (const dir of dirs) assert.deepEqual(pages(dir), built);
  });

  test('CAC-8 many apps wait for a Redis that hangs no longer than one when the server stops', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({}));
    const store = await redis(t);
    const apps = Array.from({ length: 12 }, (_, n) => ({ name: `app${n}`, build: join(copy(t, nextRs, app, n), '.next-rs'), hosts: [`app${n}.test`] }));
    const server = await nextRsServe(apps, { defaults: { redis: `unix://${store.socket}` } });
    await store.pause();
    const start = performance.now();
    await server.stop();
    const took = performance.now() - start;
    await store.resume();
    // One after another they need 1 s each.
    assert.ok(took < 6000, `${took} ms`);
    assert.doesNotMatch(server.log, /panicked/);
  });

  test("CAC-8 values of 'use cache' that were made without Redis become one when it is back", { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({ cacheComponents: true }));
    const store = await redis(t);
    await store.stop();
    const both = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
    const [mine, other] = [await shown(both[0], '/data'), await shown(both[1], '/data')];
    assert.notEqual(mine, other);
    await store.start();
    // A visit is enough for a server to share what it has. The newest one wins.
    for (const end = Date.now() + 30_000; (await shown(both[0], '/data')) !== other; await new Promise((resolve) => setTimeout(resolve, 50))) {
      assert.ok(Date.now() < end, 'two versions');
      assert.equal(await shown(both[1], '/data'), other);
    }
  });

  test("CAC-8 a slow 'use cache' function runs once for a revalidation", { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain({ cacheComponents: true }).prepare(dir);
        writeFileSync(join(dir, 'app/posts.js'), "export async function posts() {\n  'use cache';\n  await new Promise((resolve) => setTimeout(resolve, 1500));\n  console.log('ran posts');\n  return Date.now();\n}\n");
        writeFileSync(join(dir, 'pages/api/again.js'), "export default async (req, res) => {\n  await res.revalidate('/');\n  res.end('done');\n};\n");
      },
    });
    const server = await nextRs(copy(t, nextRs, app, 1), withRedis(await redis(t)));
    await shown(server, '/data');
    const runs = () => server.log.split('ran posts').length;
    const before = runs();
    assert.equal((await fetchRaw(server, '/api/again')).status, 200);
    const page = await shown(server, '/');
    assert.equal(await shown(server, '/data'), page);
    assert.equal(runs() - before, 1);
  });

  test('CAC-8 a server starts with very many news, and shares a large page', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain({}).prepare(dir);
        mkdirSync(join(dir, 'pages/large'), { recursive: true });
        writeFileSync(join(dir, 'pages/large/[size].jsx'), "export const getStaticPaths = () => ({ paths: [], fallback: 'blocking' });\nexport const getStaticProps = ({ params }) => ({ props: { made: Date.now(), size: Number(params.size) } });\nexport default ({ made, size }) => <><p>{`page=${made};`}</p><i>{'x'.repeat(size * 2 ** 20)}</i></>;\n");
        writeFileSync(join(dir, 'pages/api/large.js'), "export default async (req, res) => {\n  await res.revalidate(`/large/${req.query.size}`);\n  res.end('done');\n};\n");
      },
    });
    const store = await redis(t);
    const a = await nextRs(copy(t, nextRs, app, 1), withRedis(store));
    const own = await client(t, store);
    const [news] = (await own.keys('*')).filter((key) => key.endsWith(':news'));
    await refreshMade(a);
    for (const end = Date.now() + 10_000; !(await own.hKeys(news)).some((field) => field.includes('/made')); await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, 'no news');
    // Far more than 32 MB, which a connection with a subscription gets at most (`client-output-buffer-limit`).
    for (let i = 0; i < 40; i++) {
      const fields = Array.from({ length: 5000 }, (_, n) => `tag:${i}-${n}-${'x'.repeat(100)}`);
      await own.hSet(news, Object.fromEntries(fields.map((field) => [field, JSON.stringify({ at: Date.now(), what: { tag: { tag: field.slice(4), stale: null, expired: Date.now() } } })])));
    }
    const b = await nextRs(copy(t, nextRs, app, 2), withRedis(store));
    for (const end = Date.now() + 40_000; (await shown(b, '/made')) !== (await shown(a, '/made')); await new Promise((resolve) => setTimeout(resolve, 100))) assert.ok(Date.now() < end, b.log);
    // The first one is shared, and the second one is too large for that. The others still hear that it is new.
    for (const size of [38, 70]) {
      const path = `/large/${size}`;
      await shown(a, path);
      const old = await shown(b, path);
      assert.equal((await fetchRaw(a, `/api/large?size=${size}`)).status, 200);
      const now = await changed(b, path, old, `${size} MiB: the other server is still old`);
      if (size < 64) assert.equal(now, await shown(a, path), 'not shared');
    }
    assert.doesNotMatch(a.log + b.log, /Redis does not work/);
  });

  for (const [name, away, back] of [['is gone', 'stop', 'start'], ['hangs', 'pause', 'resume']]) {
    test(`CAC-8 a page that another server made from old data while Redis ${name} does not stay`, { skip }, async (t) => {
      const app = await build('fixtures/apps/cache-redis', {
        prepare(dir) {
          plain({}).prepare(dir);
          mkdirSync(join(dir, 'app/item/[id]'), { recursive: true });
          writeFileSync(join(dir, 'app/item/[id]/page.jsx'), "import { posts } from '../../posts';\nexport const generateStaticParams = () => [];\nexport default async ({ params }) => {\n  await params;\n  return <p>{`page=${Date.now()} posts=${await posts()};`}</p>;\n};\n");
        },
      });
      const store = await redis(t);
      const [a, b] = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
      const posts = async (server, path) => Number(/posts=(\d+)/.exec(await shown(server, path))[1]);
      const old = await posts(a, '/data');
      assert.equal(await posts(b, '/data'), old);
      await store[away]();
      await refresh(a, 'tag=posts');
      const now = await posts(a, '/item/1');
      assert.ok(now > old);
      await new Promise((resolve) => setTimeout(resolve, 20));
      // The newer page of the two, with the older data.
      assert.equal(await posts(b, '/item/1'), old);
      await store[back]();
      for (const end = Date.now() + 30_000; (await posts(b, '/item/1')) < now; await new Promise((resolve) => setTimeout(resolve, 50))) assert.ok(Date.now() < end, 'the old data stays');
      for (const end = Date.now() + 30_000; (await shown(a, '/item/1')) !== (await shown(b, '/item/1')); await new Promise((resolve) => setTimeout(resolve, 50))) assert.ok(Date.now() < end, 'two versions');
      assert.ok((await posts(a, '/item/1')) >= now, 'the old data came to the server that was right');
    });
  }

  for (const [name, config, all] of [
    ['', {}, ['/made', '/late/1', '/late/data', '/item/1', '/fixed']],
    [", also with 'use cache'", { cacheComponents: true }, ['/made', '/']],
  ]) test(`CAC-8 a break of Redis for one server only leaves no old page on the others${name}`, { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain(config).prepare(dir);
        mkdirSync(join(dir, 'pages/api'), { recursive: true });
        writeFileSync(join(dir, 'pages/api/late.js'), "export default async (req, res) => {\n  await res.revalidate(req.query.path);\n  res.end('done');\n};\n");
        if (config.cacheComponents) return;
        mkdirSync(join(dir, 'pages/late'), { recursive: true });
        writeFileSync(join(dir, 'pages/late/[id].jsx'), "export const getStaticPaths = () => ({ paths: [], fallback: 'blocking' });\nexport const getStaticProps = () => ({ props: { made: Date.now() } });\nexport default ({ made }) => <p>{`page=${made};`}</p>;\n");
        const read = "import { unstable_cache } from 'next/cache';\nconst read = unstable_cache(async (id) => Date.now(), ['read'], { revalidate: 3600 });\n";
        // With data that the page keeps longer than itself.
        writeFileSync(join(dir, 'pages/late/data.jsx'), `${read}export const getStaticProps = async () => ({ props: { made: Date.now(), posts: await read('pages') } });\nexport default ({ made, posts }) => <p>{\`page=${'${made}'} posts=${'${posts}'};\`}</p>;\n`);
        // The same for pages of the App Router, in the build and later.
        for (const [name, before] of [['item/[id]', 'export const generateStaticParams = () => [];\n'], ['fixed', '']]) {
          mkdirSync(join(dir, 'app', name), { recursive: true });
          writeFileSync(join(dir, 'app', name, 'page.jsx'), `${read}${before}export default async () => <p>{\`page=${'${Date.now()}'} posts=${'${await read(' + `'${name}'` + ')}'};\`}</p>;\n`);
        }
      },
    });
    const store = await redis(t);
    // The other server never notices anything.
    const way = await wayTo(t, store);
    const [a, b] = await Promise.all([way, store].map((to, n) => nextRs(copy(t, nextRs, app, n), withRedis(to))));
    // One page of the build, and one that came later.
    const paths = all.map((path) => [path, `/api/late?path=${path}`]);
    const old = {};
    for (const [path, renew] of paths) {
      // So the worker of each server has a copy, also of the page that Rust sends.
      assert.equal((await fetchRaw(a, renew)).status, 200);
      old[path] = await shown(a, path);
      for (const end = Date.now() + 10_000; (await shown(b, path)) !== old[path]; await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, `${path}: not shared`);
    }
    await way.close(a);
    const now = {};
    for (const [path, renew] of paths) {
      assert.equal((await fetchRaw(a, renew)).status, 200);
      assert.equal(await shown(b, path), old[path]);
      now[path] = await shown(a, path);
      assert.notEqual(now[path], old[path], path);
    }
    way.open();
    const posts = (text) => Number(/posts=(\d+)/.exec(text)?.[1] ?? 0);
    for (const [path] of paths) {
      // Nobody visits the first server.
      const last = await changed(b, path, old[path], `${path}: the old page stays`);
      assert.ok(posts(last) >= posts(now[path]), `${path}: a new page with old data`);
      for (const end = Date.now() + 10_000; ; await new Promise((resolve) => setTimeout(resolve, 20))) {
        const [one, two] = [await shown(a, path), await shown(b, path)];
        assert.ok(posts(one) >= posts(now[path]), `${path}: the old data is back`);
        if (one === two) break;
        assert.ok(Date.now() < end, `${path}: two versions`);
      }
    }
    assert.doesNotMatch(b.log, /Redis/);
  });

  for (const [name, isFirstAway, isTimed] of [
    ['that made it again', true, false],
    ['that did not hear of it', false, false],
    ['that made it again, also with a timer', true, true],
    ['that did not hear of it, also with a timer', false, true],
  ]) test(`CAC-8 a page that was made from old data does not win after a break of Redis for the server ${name}`, { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain({}).prepare(dir);
        // Two pages with the same data, which they keep.
        mkdirSync(join(dir, 'pages/late'), { recursive: true });
        writeFileSync(join(dir, 'pages/late/[id].jsx'), "import { unstable_cache } from 'next/cache';\nconst read = unstable_cache(async () => Date.now(), ['read'], { revalidate: 3600 });\nexport const getStaticPaths = () => ({ paths: PATHS, fallback: 'blocking' });\nexport const getStaticProps = async () => ({ props: { posts: await read(), made: Date.now() }REVALIDATE });\nexport default ({ made, posts }) => <p>{`page=${made} posts=${posts};`}</p>;\n".replace('PATHS', isTimed ? "['/late/2']" : '[]').replace('REVALIDATE', isTimed ? ', revalidate: 8' : ''));
        writeFileSync(join(dir, 'pages/api/late.js'), "export default async (req, res) => {\n  await res.revalidate('/late/2');\n  res.end('done');\n};\n");
      },
    });
    const store = await redis(t);
    const way = await wayTo(t, store);
    const [a, b] = await Promise.all((isFirstAway ? [way, store] : [store, way]).map((to, n) => nextRs(copy(t, nextRs, app, n), withRedis(to))));
    const posts = async (server, path) => Number(/posts=(\d+)/.exec(await shown(server, path))[1]);
    // The page of the build is old by then, so that a visit makes it again.
    if (isTimed) await new Promise((resolve) => setTimeout(resolve, 8000));
    const old = await posts(a, '/late/1');
    for (const end = Date.now() + 10_000; (await posts(b, '/late/1')) !== old; await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, 'not shared');
    // So it has the data too, not only a page.
    assert.equal(await posts(b, '/late/3'), old);
    await way.close(isFirstAway ? a : b);
    assert.equal((await fetchRaw(a, '/api/late')).status, 200);
    const now = await posts(a, '/late/2');
    assert.ok(now > old);
    await new Promise((resolve) => setTimeout(resolve, 20));
    // The newer page of the two, with the older data.
    const first = await shown(b, '/late/2');
    const other = isTimed ? await changed(b, '/late/2', first) : first;
    assert.ok(Number(/posts=(\d+)/.exec(other)[1]) <= old);
    way.open();
    for (const end = Date.now() + 10_000; ; await new Promise((resolve) => setTimeout(resolve, 50))) {
      const [one, two] = [await shown(b, '/late/2'), await shown(a, '/late/2')];
      assert.ok((await posts(a, '/late/2')) >= now, 'the old data came to the server that was right');
      if (one === two && Number(/posts=(\d+)/.exec(one)[1]) >= now) break;
      assert.ok(Date.now() < end, 'the old data stays');
    }
  });

  test('CAC-8 the 404 of the build does not replace a page that somebody published', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', draft);
    const store = await redis(t);
    const file = join(app, 'post.txt');
    const options = { env: { ...withRedis(store).env, POST: file } };
    const a = await nextRs(copy(t, nextRs, app, 1), options);
    assert.equal(await post(a), '404 ');
    writeFileSync(file, '');
    const publish = async (server) => assert.equal((await fetchRaw(server, '/api/post')).status, 200);
    await publish(a);
    assert.match(await post(a), /^200 page/);
    // As a full Redis does.
    const own = await client(t, store);
    await own.del((await own.keys('*')).filter((key) => !key.endsWith(':news')));
    const b = await nextRs(copy(t, nextRs, app, 2), options);
    assert.match(await post(b), /^200 page/);
    for (const end = Date.now() + 10_000; (await post(a)) !== (await post(b)); await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, 'two versions');
    assert.match(await post(a), /^200 page/);
    // The other post is still a draft for the build, and nobody made it again.
    assert.equal(await post(b, '/post/2'), '404 ');
    // One that is really gone now is gone everywhere.
    rmSync(file);
    await publish(b);
    for (const server of [b, a]) for (const end = Date.now() + 10_000; (await post(server)) !== '404 '; await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, 'the old page is still there');
  });

  test('CAC-8 CAC-3 an old copy of Redis does not undo what the server kept on disk', { skip }, async (t) => {
    const app = copy(t, nextRs, await build('fixtures/apps/cache-redis', plain({})), 1);
    const store = await redis(t);
    const options = { ...withRedis(store), args: ['--extras', 'keep-revalidations'] };
    const own = await client(t, store);
    const first = await nextRs(app, options);
    await refresh(first, 'path=/timed');
    const old = await shown(first, '/timed');
    const saved = await Promise.all((await own.keys('*')).map(async (key) => [key, await own.hGetAll(key)]));
    assert.ok(saved.some(([key, news]) => key.endsWith(':news') && Object.keys(news).some((field) => field.includes('/timed'))));
    // Nobody sees this one before the server ends.
    await refresh(first, 'path=/timed');
    await first.stop();
    await own.flushAll();
    for (const [key, entry] of saved) await own.hSet(key, entry);
    const second = await nextRs(app, options);
    assert.notEqual(await shown(second, '/timed'), old);
    // And the others hear of it again.
    const third = await nextRs(copy(t, nextRs, app, 2), withRedis(store));
    assert.equal(await shown(third, '/timed'), await shown(second, '/timed'));
  });

  test('CAC-8 nobody waits for a Redis that hangs, except the first ones', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({}));
    const store = await redis(t);
    const [a, b] = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
    const old = await shown(b, '/');
    await shown(a, '/data');
    store.pause();
    const begin = Date.now();
    // Each of them has something to ask and to share.
    for (let i = 0; i < 20; i++) await refresh(a, 'tag=posts').then(() => shown(a, '/'));
    // One second for each question would be more than 20.
    assert.ok(Date.now() - begin < 20_000, `${Date.now() - begin} ms`);
    assert.equal(await shown(b, '/'), old);
    store.resume();
    await changed(b, '/', old, 'did not hear of it');
  });

  test('CAC-8 what a full Redis throws away is made again, and no old page comes back', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({}));
    const store = await redis(t);
    const a = await nextRs(copy(t, nextRs, app, 1), withRedis(store));
    const paths = ['/', '/made'];
    const old = await Promise.all(paths.map((path) => shown(a, path)));
    await refresh(a, 'tag=posts');
    await refreshMade(a);
    await shown(a, '/');
    const own = await client(t, store);
    await own.flushAll();
    for (const end = Date.now() + 30_000; (await own.keys('*:news')).length === 0; await new Promise((resolve) => setTimeout(resolve, 50))) assert.ok(Date.now() < end, 'the news are gone');
    const b = await nextRs(copy(t, nextRs, app, 2, { times: false }), withRedis(store));
    for (const [i, path] of paths.entries()) {
      const now = await shown(b, path);
      assert.notEqual(now, old[i], `${path}: that of the build`);
      for (const end = Date.now() + 10_000; (await shown(a, path)) !== now; await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, `${path}: two versions`);
    }
  });

  test('CAC-8 an old copy of Redis does not bring old pages back, and lost news come back', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({}));
    const store = await redis(t);
    const a = await nextRs(copy(t, nextRs, app, 1), withRedis(store));
    const own = await client(t, store);
    const first = await shown(a, '/made');
    await refreshMade(a);
    const second = await shown(a, '/made');
    assert.notEqual(second, first);
    const entries = async () => (await own.keys('*')).filter((key) => !key.endsWith(':news'));
    const saved = await Promise.all((await entries()).map(async (key) => [key, await own.hGetAll(key)]));
    assert.ok(saved.length > 0);
    await refreshMade(a);
    const third = await shown(a, '/made');
    assert.notEqual(third, second);
    // The page is as before, and only the news say that there was a newer one.
    for (const [key, entry] of saved) await own.hSet(key, entry);
    const b = await nextRs(copy(t, nextRs, app, 2), withRedis(store));
    assert.notEqual(await shown(b, '/made'), second, 'the old copy');

    // All is gone, and at once somebody has other news. The heartbeat must still see that the rest is missing.
    const [news] = await own.keys('*:news');
    const before = (await own.hKeys(news)).filter((field) => field.startsWith('page:'));
    assert.ok(before.length > 0);
    await own.flushAll();
    await refresh(a, 'tag=other');
    assert.equal((await own.keys('*:news')).length, 1);
    for (const end = Date.now() + 30_000; !(await own.hKeys(news)).includes(before[0]); await new Promise((resolve) => setTimeout(resolve, 50))) assert.ok(Date.now() < end, 'the older news are gone');
    const c = await nextRs(copy(t, nextRs, app, 3), withRedis(store));
    assert.notEqual(await shown(c, '/made'), first, 'the version of the build');
  });

  test('CAC-8 a server that cannot make a page again keeps its old one for itself', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain({}).prepare(dir);
        writeFileSync(join(dir, 'app/timed/page.jsx'), "export const revalidate = 1;\nexport default async () => {\n  if (process.env.BROKEN) {\n    await new Promise((resolve) => setTimeout(resolve, 500));\n    throw new Error('on purpose');\n  }\n  return <p>{`page=${Date.now()};`}</p>;\n};\n");
        mkdirSync(join(dir, 'pages/late'), { recursive: true });
        writeFileSync(join(dir, 'pages/late/[id].jsx'), "export const getStaticPaths = () => ({ paths: [], fallback: 'blocking' });\nexport const getStaticProps = () => ({ props: { made: Date.now() } });\nexport default ({ made }) => <p>{`page=${made};`}</p>;\n");
        writeFileSync(join(dir, 'pages/api/late.js'), "export default async (req, res) => {\n  await res.revalidate('/late/1');\n  res.end('done');\n};\n");
      },
    });
    const store = await redis(t);
    const env = { NEXT_RS_REDIS: `unix://${store.socket}` };
    const [good, broken] = await Promise.all([{}, { BROKEN: '1' }].map((more, n) => nextRs(copy(t, nextRs, app, n), { env: { ...env, ...more } })));
    const time = (text) => Number(/\d+/.exec(text)[0]);
    let newest = 0;
    for (const end = Date.now() + 12_000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 50))) {
      const [mine] = await Promise.all([shown(good, '/timed'), shown(broken, '/timed')]);
      assert.ok(time(mine) >= newest, `an older page is back after ${newest - time(mine)} ms`);
      newest = time(mine);
    }
    assert.match(broken.log, /on purpose/);
    // The broken one shows what the good one made.
    assert.ok(time(await shown(broken, '/timed')) > newest - 5000);

    // A page that the build does not have, made again while Redis is away.
    const old = await shown(good, '/late/1');
    assert.equal(await shown(broken, '/late/1'), old);
    await store.stop();
    assert.equal((await fetchRaw(good, '/api/late')).status, 200);
    const now = await shown(good, '/late/1');
    assert.notEqual(now, old);
    await store.start();
    // It hears that its version is old. Then it gets that of the other one or makes a newer one, which both show.
    for (const end = Date.now() + 30_000; ; await new Promise((resolve) => setTimeout(resolve, 50))) {
      const [one, two] = [await shown(broken, '/late/1'), await shown(good, '/late/1')];
      assert.ok(time(two) >= time(now), 'an older page is back');
      if (time(one) >= time(now) && one === two) break;
      assert.ok(Date.now() < end, 'the other server is still old');
    }
  });

  test('CAC-8 two versions of the same millisecond become one', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', plain({}));
    const store = await redis(t);
    const [a, b] = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
    await refreshMade(a);
    const mine = await shown(a, '/made');
    for (const end = Date.now() + 10_000; (await shown(b, '/made')) !== mine; ) assert.ok(Date.now() < end, 'not shared');
    // As if another server had been first in that millisecond: the same time, another text.
    const own = await client(t, store);
    const other = mine.replace(/\d/, (digit) => String((Number(digit) + 1) % 10));
    const { RESP_TYPES } = createRequire(join(root, 'compat/oracle/package.json'))('redis');
    const raw = own.withTypeMapping({ [RESP_TYPES.BLOB_STRING]: Buffer });
    let count = 0;
    for (const key of (await own.keys('*')).filter((key) => !key.endsWith(':news'))) {
      const value = await raw.hGet(key, 'value');
      if (!value.includes(mine)) continue;
      // As long as before, so the lengths in it are still right.
      const changedValue = Buffer.from(value.toString('latin1').replaceAll(mine, other), 'latin1');
      await own.hSet(key, 'value', changedValue);
      count++;
    }
    assert.equal(count, 1);
    // A new connection makes everybody look again.
    for (const type of ['normal', 'pubsub']) await own.sendCommand(['CLIENT', 'KILL', 'TYPE', type]);
    for (const server of [a, b]) assert.equal(await changed(server, '/made', mine, 'two versions'), other);
  });

  test('CAC-8 SEC-1 two apps and two builds never share a key, and no app sees the address', { skip }, async (t) => {
    const app = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        plain({}).prepare(dir);
        writeFileSync(join(dir, 'pages/api/env.js'), 'export default (req, res) => res.json([process.env, process.argv]);\n');
      },
    });
    const store = await redis(t);
    const apps = ['one', 'two'].map((name) => ({ name, build: join(copy(t, nextRs, app, name), '.next-rs'), hosts: [name] }));
    const server = await nextRsServe(apps, { defaults: { redis: `unix://${store.socket}` } });
    const of = (host) => ({ host });
    const old = await shown(server, '/', of('two'));
    assert.equal((await fetchRaw(server, '/api/refresh?tag=posts', { method: 'POST', headers: of('one') })).status, 200);
    assert.notEqual(await shown(server, '/', of('one')), old);
    assert.equal(await shown(server, '/', of('two')), old);
    for (const { name } of apps) {
      const { status, body } = await fetchRaw(server, '/api/env', { headers: of(name) });
      assert.equal(status, 200);
      assert.doesNotMatch(body, /redis\.sock/);
    }
    // The other one has something of its own there too.
    assert.equal((await fetchRaw(server, '/api/refresh?path=/timed', { method: 'POST', headers: of('two') })).status, 200);
    const reader = await client(t, store);
    const keys = await reader.keys('*');
    const owners = new Set(keys.map((key) => key.split(':').slice(0, 3).join(':')));
    assert.equal(owners.size, 2, keys.join('\n'));
    // Nothing stays for ever when a build is gone.
    for (const key of keys) assert.ok((await reader.ttl(key)) > 0, key);
  });
});

describe('next-rs purge', { concurrency: 2 }, () => {
  const purge = (server, ...args) => promisify(execFile)(binary, ['purge', ...args, '-c', join(server.folder, 'next-rs.toml')]);
  const app = () => build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({}).prepare(dir);
      mkdirSync(join(dir, 'app/blog/[slug]'), { recursive: true });
      writeFileSync(join(dir, 'app/blog/[slug]/page.jsx'), "export const generateStaticParams = () => [{ slug: 'a' }, { slug: 'é' }];\nexport default async ({ params }) => {\n  await params;\n  return <p>{`page=${Date.now()};`}</p>;\n};\n");
      writeFileSync(join(dir, 'pages/throws.jsx'), 'export const getStaticProps = () => {\n  if (process.env.THROWS) throw new Error("on purpose");\n  return { props: { made: Date.now() } };\n};\nexport default ({ made }) => <p>{`page=${made};`}</p>;\n');
    },
  });

  test('CAC-9 the next visit gets a new page, also of an app that sleeps', { skip }, async (t) => {
    const apps = ['one', 'two'].map((name, i) => ({ name, build: join(copy(t, nextRs, dir, name), '.next-rs'), hosts: [name], env: i === 0 ? { THROWS: '1' } : {} }));
    const server = await nextRsServe(apps);
    const of = (host) => ({ host });
    const ways = [
      ['/', '--tag', 'posts'],
      ['/', '--path', '/'],
      ['/timed', '--path', '/timed/'],
      ['/made', '--path', '/made'],
      ['/blog/a', '--path', '/blog/a'],
      ['/blog/%C3%A9', '--path', '/blog/é'],
      ['/blog/a', '--path', '/blog/[slug]'],
    ];
    const other = await Promise.all(ways.map(([path]) => shown(server, path, of('two'))));
    // Once while it sleeps, and then while its worker runs.
    for (const [path, ...what] of [...ways, ...ways]) {
      const old = await shown(server, path, of('one'));
      await purge(server, 'one', ...what);
      assert.notEqual(await shown(server, path, of('one')), old, what.join(' '));
    }
    assert.deepEqual(await Promise.all(ways.map(([path]) => shown(server, path, of('two')))), other, 'the other app');
    // It says what does not work.
    const old = await shown(server, '/throws', of('one'));
    for (const [args, why] of [
      [['none', '--tag', 'a'], /no app `none`/],
      [['one', '--path', '/nope'], /no such page/],
      [['one', '--path', 'nope'], /starts with a slash/],
      [['one', '--path', '/api/made'], /API route/],
      [['one', '--path', '/throws'], /answered 500/],
    ]) await assert.rejects(purge(server, ...args), ({ code, stderr }) => code === 1 && why.test(stderr), args.join(' '));
    assert.equal(await shown(server, '/throws', of('one')), old);
  });

  test('CAC-9 a route in a group, which no address shows', { skip }, async (t) => {
    const grouped = await build('fixtures/apps/cache-redis', {
      prepare(dir) {
        mkdirSync(join(dir, 'app/(shop)/products/[id]'), { recursive: true });
        writeFileSync(join(dir, 'app/(shop)/products/[id]/page.jsx'), "export const generateStaticParams = () => [{ id: '1' }];\nexport default async ({ params }) => {\n  await params;\n  return <p>{`page=${Date.now()};`}</p>;\n};\n");
        plain({}).prepare(dir);
      },
    });
    const server = await nextRsServe([{ name: 'one', build: join(copy(t, nextRs, grouped, 1), '.next-rs'), hosts: ['app.test'] }]);
    const headers = { host: 'app.test' };
    const old = await shown(server, '/products/1', headers);
    await purge(server, 'one', '--path', '/products/[id]');
    assert.notEqual(await shown(server, '/products/1', headers), old);
  });

  test('CAC-9 CAC-4 OBS-2 the cache handler of the app hears of a purge, and so do the servers that share it', { skip }, async (t) => {
    const own = await build('fixtures/apps/cache-redis');
    const { socket } = await redis(t);
    const [a, b] = await Promise.all([1, 2].map((n) => nextRsServe([{ name: 'one', build: join(copy(t, nextRs, own, n), '.next-rs'), hosts: ['app.test'], env: { REDIS_SOCKET: socket } }])));
    const headers = { host: 'app.test' };
    for (const [path, ...what] of [['/', '--tag', 'posts'], ['/timed', '--path', '/timed']]) {
      const old = await shown(a, path, headers);
      assert.equal(await shown(b, path, headers), old, 'not shared');
      const explain = async (server) => JSON.parse((await promisify(execFile)(binary, ['cache', 'explain', `http://app.test${path}`, '--json', '-c', join(server.folder, 'next-rs.toml')])).stdout).result;
      assert.deepEqual([await explain(a), await explain(b)], ['hit', 'hit']);
      await purge(a, 'one', ...what);
      assert.deepEqual([await explain(a), await explain(b)], ['miss', 'miss']);
      assert.notEqual(await shown(b, path, headers), old, path);
    }
  });

  test('OBS-2 CAC-8 `cache explain` puts nothing into Redis', { skip }, async (t) => {
    const store = await redis(t);
    const server = await nextRsServe([{ name: 'one', build: join(copy(t, nextRs, dir, 'ask'), '.next-rs'), hosts: ['app.test'] }], { defaults: { redis: `unix://${store.socket}` } });
    const own = await client(t, store);
    const entries = async () => (await own.keys('*')).filter((key) => !key.endsWith(':news'));
    const explain = async (path) => JSON.parse((await promisify(execFile)(binary, ['cache', 'explain', `http://app.test${path}`, '--json', '-c', join(server.folder, 'next-rs.toml')])).stdout);
    // `IncrementalCache.get` stores a page of `notFoundRoutes` when it only looks for it, and does not wait for that.
    await explain('/gone');
    for (const end = Date.now() + 1000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 50))) assert.deepEqual(await entries(), []);
    assert.equal((await fetchRaw(server, '/gone', { headers: { host: 'app.test' } })).status, 404);
    await purge(server, 'one', '--path', '/timed');
    const now = await shown(server, '/timed');
    // As a full Redis does. The worker has to ask again after a break.
    const all = await entries();
    assert.ok(all.length > 0);
    await own.del(all);
    await own.sendCommand(['CLIENT', 'KILL', 'TYPE', 'pubsub']);
    for (const end = Date.now() + 20_000; !/works again/.test(server.log); await new Promise((resolve) => setTimeout(resolve, 20))) assert.ok(Date.now() < end, server.log);
    assert.equal((await explain('/timed')).result, 'hit');
    assert.deepEqual(await entries(), []);
    // A visit does.
    assert.equal(await shown(server, '/timed'), now);
    assert.ok((await entries()).length > 0);
  });

  test('CAC-8 CAC-9 OBS-2 all servers with the same Redis hear of a purge', { skip }, async (t) => {
    const store = await redis(t);
    const servers = await Promise.all([1, 2].map((n) => nextRsServe([{ name: 'one', build: join(copy(t, nextRs, dir, n), '.next-rs'), hosts: ['app.test'] }], { defaults: { redis: `unix://${store.socket}` } })));
    const [a, b] = servers;
    for (const [path, ...what] of [['/', '--tag', 'posts'], ['/timed', '--path', '/timed'], ['/made', '--path', '/made']]) {
      const old = await shown(b, path);
      await purge(a, 'one', ...what);
      const now = await shown(a, path);
      assert.notEqual(now, old);
      assert.equal(await changed(b, path, old, `${path}: the other server is still old`), now);
    }
    // Each server also knows why (OBS-2).
    await purge(a, 'one', '--tag', 'posts');
    const explain = async (server) => JSON.parse((await promisify(execFile)(binary, ['cache', 'explain', 'http://app.test/', '--json', '-c', join(server.folder, 'next-rs.toml')])).stdout);
    for (const server of servers) {
      let found;
      for (const end = Date.now() + 10_000; (found = await explain(server)).result === 'hit'; ) assert.ok(Date.now() < end, 'the other server did not hear');
      assert.equal(found.result, 'miss', JSON.stringify(found));
      assert.match(found.reason, /`posts`/);
      assert.ok(found.tags.includes('posts'));
    }
  });

  let dir;
  before(async () => {
    if (!skip) dir = await app();
  }, { timeout: 120_000 });
});

test('CAC-5 nobody gets the answer of another user, also with a shared cache', { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({}).prepare(dir);
      const write = (file, text) => {
        mkdirSync(join(dir, file, '..'), { recursive: true });
        writeFileSync(join(dir, file), text);
      };
      write('proxy.js', "import { NextResponse } from 'next/server';\nexport default (request) => {\n  const response = NextResponse.next();\n  response.cookies.set('seen', request.cookies.get('user')?.value ?? 'nobody');\n  return response;\n};\nexport const config = { matcher: ['/timed', '/me', '/old-me', '/draft', '/old-draft'] };\n");
      write('lib/of.js', "import { unstable_cache } from 'next/cache';\n// A value for each user, which is in the cache of all.\nexport const of = unstable_cache(async (user) => `value-of-${user}`, ['of'], { tags: ['of'] });\n");
      write('app/me/page.jsx', "import { cookies } from 'next/headers';\nimport { of } from '../../lib/of';\nexport default async ({ searchParams }) => {\n  const user = (await cookies()).get('user')?.value ?? 'nobody';\n  return <p>{`[user=${user} ${await of(user)} q=${(await searchParams).q}]`}</p>;\n};\n");
      write('app/api/me/route.js', "import { cookies } from 'next/headers';\nexport async function GET(request) {\n  const user = (await cookies()).get('user')?.value ?? 'nobody';\n  return new Response(`[user=${user} value-of-${user} q=${new URL(request.url).searchParams.get('q')}]`, { headers: { 'set-cookie': `seen=${user}` } });\n}\n");
      write('pages/old-me.jsx', "export const getServerSideProps = ({ req, query }) => ({ props: { user: req.cookies.user ?? 'nobody', q: query.q } });\nexport default ({ user, q }) => <p>{`[user=${user} value-of-${user} q=${q}]`}</p>;\n");
      write('app/api/draft/route.js', "import { draftMode } from 'next/headers';\nexport async function GET() {\n  (await draftMode()).enable();\n  return new Response('on');\n}\n");
      write('app/draft/page.jsx', "import { draftMode } from 'next/headers';\nexport const revalidate = 1;\nexport default async () => <p>{(await draftMode()).isEnabled ? '[secret]' : '[public]'}</p>;\n");
      write('pages/old-draft.jsx', "export const getStaticProps = ({ draftMode }) => ({ props: { text: draftMode ? '[secret]' : '[public]' }, revalidate: 1 });\nexport default ({ text }) => <p>{text}</p>;\n");
    },
  });
  const store = await redis(t);
  const servers = await Promise.all([1, 2].map((n) => nextRs(copy(t, nextRs, app, n), withRedis(store))));
  const draft = (await fetchRaw(servers[0], '/api/draft')).headers['set-cookie'][0].split(';')[0];
  const plainText = (body) => body.replaceAll('<!-- -->', '');
  // For three seconds, so that the pages with a timer are made again meanwhile.
  const end = Date.now() + 3000;
  let count = 0;
  await Promise.all(Array.from({ length: 24 }, async (_, i) => {
    const user = `u${i}`;
    for (let n = i; Date.now() < end || (count <= 48 && Date.now() < end + 60_000); n++) {
      const server = servers[n % 2];
      const path = ['/me', '/api/me', '/old-me'][n % 3];
      const own = await fetchRaw(server, `${path}?q=${n}`, { headers: { cookie: `user=${user}` } });
      assert.ok(plainText(own.body).includes(`[user=${user} value-of-${user} q=${n}]`), `${path} for ${user}: ${own.body.slice(0, 2000)}`);
      assert.deepEqual(own.headers['set-cookie'].map((c) => c.split(';')[0]).filter((c) => c !== `seen=${user}`), [], path);
      // Pages for everybody: a writer sees the draft, and nobody else ever does.
      const isWriter = i % 4 === 0;
      for (const shared of ['/draft', '/old-draft']) {
        const { body, headers } = await fetchRaw(server, shared, { headers: { cookie: `user=${user}${isWriter ? `; ${draft}` : ''}` } });
        assert.ok(plainText(body).includes(isWriter ? '[secret]' : '[public]'), `${shared} for ${user}: ${isWriter}`);
        assert.deepEqual(headers['set-cookie'].map((c) => c.split(';')[0]), [`seen=${user}`], shared);
      }
      count++;
    }
  }));
  assert.ok(count > 48, `${count} rounds`);
  // And what is personal does not say that a cache in front may keep it.
  const { headers } = await fetchRaw(servers[0], '/me', { headers: { cookie: 'user=ann' } });
  assert.match(String(headers['cache-control']), /private|no-store/);
});

/** An app with pages of 100 kB each, `/big/<id>`, made on the first visit. One of them, `built`, is in the build. */
const withBigPages = (config) => build('fixtures/apps/cache-redis', {
  prepare(dir) {
    plain(config).prepare(dir);
    mkdirSync(join(dir, 'app/big/[id]'), { recursive: true });
    writeFileSync(join(dir, 'app/big/[id]/page.jsx'), "export const generateStaticParams = () => [{ id: 'built' }];\nexport default async ({ params }) => <p title={'x'.repeat(100_000)}>{`page=${Date.now()}; id=${(await params).id};`}</p>;\n");
  },
});

test('CAC-6 the cache stays below its limits, and what the build made stays', { skip }, async (t) => {
  const app = await withBigPages({});
  const folder = (dir) => join(dir, '.next-rs/files', basename(app), '.next/server/route-cache');
  /** The bytes that the app wrote on top of the build. */
  const size = (dir) => readdirSync(folder(dir), { recursive: true, withFileTypes: true }).reduce((sum, file) => sum + (file.isFile() ? statSync(join(file.parentPath, file.name), { throwIfNoEntry: false })?.size ?? 0 : 0), 0);
  const [own, other] = [copy(t, nextRs, app, 1), copy(t, nextRs, app, 2)];
  const before = size(own);
  const limited = await nextRs(own, { args: ['--cache-disk-limit', '2', '--cache-memory-limit', '1'] });
  const free = await nextRs(other);
  const ids = Array.from({ length: 30 }, (_, i) => `/big/${i}`);
  for (const server of [limited, free]) await Promise.all(ids.map((path) => shown(server, path)));
  // As in Next.js: no limit.
  const most = size(other) - before;
  assert.ok(most > 6 * 2 ** 20, `${most} bytes`);
  for (const end = Date.now() + 60_000; size(own) - before > 2 * 2 ** 20; await new Promise((resolve) => setTimeout(resolve, 100))) assert.ok(Date.now() < end, `${size(own) - before} bytes`);
  assert.ok(size(own) >= before, 'pages of the build are gone');
  // Every page still works, also those that are gone.
  for (const path of ['/', '/timed', '/made', '/big/built', ...ids]) await shown(limited, path);
  assert.equal(size(other) - before, most);
});

test('CAC-6 the limit also holds for an app that sleeps before the next look', { skip }, async (t) => {
  const own = copy(t, nextRs, await withBigPages({}), 'short');
  const files = join(own, '.next-rs/files');
  const pages = join(files, readdirSync(files, { recursive: true }).find((path) => path.endsWith('server/route-cache')));
  const size = () => readdirSync(pages, { recursive: true, withFileTypes: true }).reduce((sum, file) => sum + (file.isFile() ? statSync(join(file.parentPath, file.name), { throwIfNoEntry: false })?.size ?? 0 : 0), 0);
  const before = size();
  const server = await nextRsServe([{ name: 'short', build: join(own, '.next-rs'), hosts: ['app.test'] }], { defaults: { idle_timeout: '100ms' }, cache: { disk_limit: '1MiB' } });
  await Promise.all(Array.from({ length: 20 }, (_, i) => shown(server, `/big/${i}`)));
  assert.ok(size() - before > 2 ** 20);
  for (const end = Date.now() + 20_000; size() - before > 2 ** 20; await new Promise((resolve) => setTimeout(resolve, 100))) assert.ok(Date.now() < end, `${size() - before} bytes`);
});

for (const [name, isOutside] of [['', false], [', with a distDir outside of the project', true]]) test(`CAC-6 a build starts again after the limit took what its server made${name}`, { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      const out = `${dir}-out`;
      if (isOutside) t.after(() => rmSync(out, { recursive: true, force: true }));
      plain(isOutside ? { distDir: `../${basename(out)}/.next` } : {}).prepare(dir);
    },
  });
  const own = copy(t, nextRs, app, 'again');
  const args = ['--cache-disk-limit', '1'];
  const first = await nextRs(own, { args });
  await refresh(first, 'path=/timed');
  await refreshMade(first);
  await shown(first, '/timed');
  await first.stop();
  // Far too much, so all that can go goes.
  const full = readdirSync(join(own, '.next-rs/files'), { recursive: true }).find((path) => path.endsWith('server/route-cache'));
  writeFileSync(join(own, '.next-rs/files', full, 'other.html'), 'x'.repeat(3 * 1024 * 1024));
  const second = await nextRs(own, { args });
  const { log } = second;
  for (const end = Date.now() + 20_000; readdirSync(join(own, '.next-rs/files', full)).includes('other.html'); await new Promise((resolve) => setTimeout(resolve, 50))) assert.ok(Date.now() < end, log);
  await second.stop();
  const third = await nextRs(own, { args });
  await shown(third, '/timed');
});

test('CAC-6 no memory at all, also when the app wants some', { skip }, async (t) => {
  // Nothing on disk either, so each visit makes the page again.
  const app = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({ experimental: { isrFlushToDisk: false } }).prepare(dir);
      mkdirSync(join(dir, 'app/blog/[slug]'), { recursive: true });
      writeFileSync(join(dir, 'app/blog/[slug]/page.jsx'), "export const generateStaticParams = () => [];\nexport default async ({ params }) => {\n  await params;\n  return <p>{`page=${Date.now()};`}</p>;\n};\n");
    },
  });
  const [none, free] = await Promise.all([nextRs(copy(t, nextRs, app, 1), { args: ['--cache-memory-limit', '0'] }), nextRs(copy(t, nextRs, app, 2))]);
  assert.notEqual(await shown(none, '/blog/a'), await shown(none, '/blog/a'));
  assert.equal(await shown(free, '/blog/a'), await shown(free, '/blog/a'));
  assert.doesNotMatch(none.log, /exceeds/);
});

test('CAC-2 a route handler with a timer keeps its own cache-control', { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({}).prepare(dir);
      for (const [name, own] of [['own', ", { headers: { 'cache-control': 'private, no-store' } }"], ['none', '']]) {
        mkdirSync(join(dir, `app/${name}`), { recursive: true });
        writeFileSync(join(dir, `app/${name}/route.js`), `export const dynamic = 'force-static';\nexport const revalidate = 3600;\nexport const GET = () => new Response('text'${own});\n`);
      }
    },
  });
  const servers = [];
  for (const start of [nextStart, nextRs]) servers.push(await start(copy(t, start, app, 'route')));
  for (const path of ['/own', '/none']) {
    const [next, ours] = await Promise.all(servers.map((server) => fetchRaw(server, path)));
    assert.deepEqual(ours.headers['cache-control'], next.headers['cache-control'], path);
    assert.deepEqual([ours.headers.vary].flat().join(', '), [next.headers.vary].flat().join(', '), path);
  }
  assert.deepEqual((await fetchRaw(servers[1], '/own')).headers['cache-control'], ['private, no-store']);
});

test('CAC-2 a page that was not found during the build stays after a restart', { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', draft);
  const file = join(app, 'post.txt');
  writeFileSync(file, '');
  const env = { POST: file };
  const { buildId } = JSON.parse(readFileSync(join(app, '.next-rs/next-rs-manifest.json'), 'utf8'));
  const paths = ['/post/1', `/_next/data/${buildId}/post/1.json`, '/post/2'];
  for (const start of [nextStart, nextRs]) {
    const own = copy(t, start, app, 'draft');
    const first = await start(own, { env });
    const seen = async (server) => Promise.all(paths.map((path) => post(server, path)));
    assert.deepEqual((await seen(first)).map((text) => text.slice(0, 4)), ['404 ', '404 ', '404 '], start.name);
    assert.equal((await fetchRaw(first, '/api/post')).status, 200);
    const now = await seen(first);
    assert.deepEqual(now.map((text) => text.slice(0, 4)), ['200 ', '200 ', '404 '], start.name);
    await first.stop();
    assert.deepEqual(await seen(await start(own, { env })), now, `${start.name} after a restart`);
  }
});

test('CAC-6 CAC-2 the limit does not turn a published page into the 404 of the build', { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', draft);
  const file = join(app, 'post.txt');
  writeFileSync(file, '');
  const own = copy(t, nextRs, app, 'limited');
  const options = { env: { POST: file }, args: ['--cache-disk-limit', '1'] };
  const first = await nextRs(own, options);
  assert.match(await post(first, '/post/1'), /^404 /);
  assert.equal((await fetchRaw(first, '/api/post')).status, 200);
  const now = await post(first, '/post/1');
  assert.match(now, /^200 /);
  await first.stop();
  // Far too much, and newer, so all that can go goes.
  const files = join(own, '.next-rs/files');
  const other = join(files, readdirSync(files, { recursive: true }).find((path) => path.endsWith('server/route-cache')), 'other.html');
  writeFileSync(other, 'x'.repeat(3 * 1024 * 1024));
  const second = await nextRs(own, options);
  for (const end = Date.now() + 20_000; existsSync(other); await new Promise((resolve) => setTimeout(resolve, 50))) assert.ok(Date.now() < end, second.log);
  assert.equal(await post(second, '/post/1'), now);
  await second.stop();
  assert.equal(await post(await nextRs(own, options), '/post/1'), now, 'after a restart');
});

test('CAC-2 a new version with the same body has its own status and headers, also after a restart', { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({}).prepare(dir);
      mkdirSync(join(dir, 'app/moved'), { recursive: true });
      writeFileSync(join(dir, 'app/moved/route.js'), "export const dynamic = 'force-static';\nexport const GET = () => new Response(null, { status: process.env.LATER ? 308 : 307, headers: { location: process.env.LATER ? '/new' : '/old' } });\n");
    },
  });
  const where = async (server) => {
    const { status, headers } = await fetchRaw(server, '/moved');
    return [status, headers.location].flat();
  };
  for (const start of [nextStart, nextRs]) {
    const own = copy(t, start, app, 'moved');
    const first = await start(own, { env: { LATER: '1' } });
    assert.deepEqual(await where(first), [307, '/old'], start.name);
    await refresh(first, 'path=/moved');
    assert.deepEqual(await where(first), [308, '/new'], start.name);
    await first.stop();
    assert.deepEqual(await where(await start(own, { env: { LATER: '1' } })), [308, '/new'], `${start.name} after a restart`);
  }
});

test('CAC-6 the memory of the worker keeps pages up to its limit', { skip }, async () => {
  // Nothing on disk, so what is not in memory any more is made again.
  const app = await withBigPages({ experimental: { isrFlushToDisk: false } });
  const [limited, free] = await Promise.all([nextRs(app, { args: ['--cache-memory-limit', '1'] }), nextRs(app)]);
  const [small, large] = await Promise.all([limited, free].map(async (server) => {
    const first = await shown(server, '/big/0');
    assert.equal(await shown(server, '/big/0'), first);
    for (let i = 1; i < 30; i++) await shown(server, `/big/${i}`);
    return (await shown(server, '/big/0')) === first;
  }));
  assert.deepEqual([small, large], [false, true]);
});

test('CAC-3 `unstable_cache` works in an API route, also before any page and after a revalidation', { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({}).prepare(dir);
      writeFileSync(join(dir, 'pages/api/cached.js'), "import { unstable_cache } from 'next/cache';\nconst read = unstable_cache(async (id) => Date.now(), ['cached'], { revalidate: 3600 });\nexport default async (req, res) => res.end(`page=${await read(req.query.id)};`);\n");
    },
  });
  await Promise.all([nextStart, nextRs].map(async (start) => {
    const server = await start(copy(t, start, app, 'api'));
    /** Next.js answers before it stores the value, so the second visit can be too early. */
    const isKept = async (id) => {
      for (const end = Date.now() + 10_000; ; await new Promise((resolve) => setTimeout(resolve, 50))) {
        const [one, two] = [await shown(server, `/api/cached?id=${id}`), await shown(server, `/api/cached?id=${id}`)];
        if (one === two) return;
        assert.ok(Date.now() < end, `${start.name} ${id}: each request makes the value again`);
      }
    };
    await isKept('first');
    await refreshMade(server);
    await isKept('second');
  }));
});

test('OBS-2 the app caches as before after `cache explain`', { skip }, async (t) => {
  // `unstable_cache` in an API route uses the cache of the last page (`globalThis.__incrementalCache`).
  const cached = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({}).prepare(dir);
      writeFileSync(join(dir, 'pages/api/cached.js'), "import { unstable_cache } from 'next/cache';\nconst read = unstable_cache(async (id) => Date.now(), ['cached'], { revalidate: 3600 });\nexport default async (req, res) => res.end(`page=${await read(req.query.id)};`);\n");
    },
  });
  // A handler can be the same object for all requests.
  const single = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({}).prepare(dir);
      writeFileSync(join(dir, 'next.config.mjs'), "import { fileURLToPath } from 'node:url';\nexport default { cacheMaxMemorySize: 0, cacheHandler: fileURLToPath(new URL('./single.mjs', import.meta.url)) };\n");
      writeFileSync(join(dir, 'single.mjs'), 'const entries = new Map();\nconst handler = {\n  get: async (key) => entries.get(key) ?? null,\n  set: async (key, value) => void entries.set(key, { value, lastModified: Date.now() }),\n  revalidateTag: async () => {},\n  resetRequestCache() {},\n};\nexport default class {\n  constructor() {\n    return handler;\n  }\n}\n');
      writeFileSync(join(dir, 'app/timed/page.jsx'), 'export const revalidate = 1;\nexport default () => <p>{`page=${Date.now()};`}</p>;\n');
    },
  });
  const server = await nextRsServe([
    { name: 'cached', build: join(copy(t, nextRs, cached, 'ask'), '.next-rs'), hosts: ['cached.test'] },
    { name: 'single', build: join(copy(t, nextRs, single, 'ask'), '.next-rs'), hosts: ['single.test'] },
  ]);
  const explain = async (url) => JSON.parse((await promisify(execFile)(binary, ['cache', 'explain', url, '--json', '-c', join(server.folder, 'next-rs.toml')])).stdout);
  const see = async (host, path) => /page=\d+/.exec((await fetchRaw(server, path, { headers: { host } })).body.replaceAll('<!-- -->', ''))?.[0];

  await fetchRaw(server, '/api/made', { headers: { host: 'cached.test' } });
  assert.match((await see('cached.test', '/api/cached?id=1')) ?? server.log, /^page=/);
  await explain('http://cached.test/made');
  // Next.js answers before it stores the value.
  for (const end = Date.now() + 10_000; ; await new Promise((resolve) => setTimeout(resolve, 50))) {
    const [one, two] = [await see('cached.test', '/api/cached?id=2'), await see('cached.test', '/api/cached?id=2')];
    if (one === two) break;
    assert.ok(Date.now() < end, 'each request makes the value again');
  }

  const old = await see('single.test', '/timed');
  await explain('http://single.test/timed');
  for (const end = Date.now() + 10_000; ; await new Promise((resolve) => setTimeout(resolve, 100))) {
    const now = await see('single.test', '/timed');
    if (now !== old) break;
    assert.ok(Date.now() < end, 'the page stays old');
  }
});

test('OBS-2 `cache explain` says what the next visit gets, and why, and changes nothing', { skip }, async (t) => {
  const app = await build('fixtures/apps/cache-redis', {
    prepare(dir) {
      plain({ rewrites: undefined }).prepare(dir);
      writeFileSync(join(dir, 'next.config.mjs'), "export default { rewrites: async () => [{ source: '/away', destination: 'http://127.0.0.1:9/' }, { source: '/short/:slug', destination: '/blog/:slug' }], redirects: async () => [{ source: '/old', destination: '/new', permanent: false }] };\n");
      const write = (file, text) => {
        mkdirSync(join(dir, file, '..'), { recursive: true });
        writeFileSync(join(dir, file), text);
      };
      write('public/hi.txt', 'hi');
      write('proxy.js', "import { NextResponse } from 'next/server';\nexport default (request) => (request.headers.get('x-forwarded-proto') === 'https' ? NextResponse.next() : NextResponse.redirect(new URL('https://one.test/secure')));\nexport const config = { matcher: '/secure' };\n");
      write('app/secure/page.jsx', 'export default () => <p>secure</p>;\n');
      write('app/blog/[slug]/page.jsx', "export const generateStaticParams = () => [{ slug: 'a' }];\nexport default async ({ params }) => {\n  await params;\n  console.log('ran blog');\n  return <p>{`page=${Date.now()};`}</p>;\n};\n");
      write('app/timed/page.jsx', "export const revalidate = 2;\nexport default () => {\n  console.log('ran timed');\n  return <p>{`page=${Date.now()};`}</p>;\n};\n");
      write('app/me/page.jsx', "import { cookies } from 'next/headers';\nexport default async () => {\n  await cookies();\n  console.log('ran me');\n  return <p>me</p>;\n};\n");
      write('app/value/route.js', "export const dynamic = 'force-static';\nexport const GET = () => new Response('value');\n");
      write('app/api/now/route.js', "export async function GET(request) {\n  console.log('ran now');\n  return new Response('now');\n}\nexport const dynamic = 'force-dynamic';\n");
      write('app/api/later/route.js', "import { revalidateTag } from 'next/cache';\nexport async function POST() {\n  revalidateTag('posts', 'max');\n  return new Response('done');\n}\n");
      write('pages/user.jsx', "export const getServerSideProps = () => {\n  console.log('ran user');\n  return { props: {} };\n};\nexport default () => <p>user</p>;\n");
      write('pages/api/hello.js', "export default (req, res) => {\n  console.log('ran hello');\n  res.end('hello');\n};\n");
    },
  });
  const server = await nextRsServe([
    { name: 'one', build: join(copy(t, nextRs, app, 'one'), '.next-rs'), hosts: ['one.test'] },
    { name: 'two', build: join(copy(t, nextRs, app, 'two'), '.next-rs'), hosts: ['two.test'] },
  ]);
  const headers = { host: 'one.test' };
  const command = (...args) => promisify(execFile)(binary, ['cache', 'explain', ...args, '-c', join(server.folder, 'next-rs.toml')]);
  const explain = async (path) => JSON.parse((await command(`http://one.test${path}`, '--json')).stdout);
  /** What it says, compared with what a visit then says. */
  const check = async (path, result, why, more = {}) => {
    const first = await explain(path);
    assert.equal(first.result, result, `${path}: ${JSON.stringify(first)}\n${server.log}`);
    assert.match(first.reason, why, path);
    for (const [name, value] of Object.entries(more)) assert.deepEqual(first[name], value, `${path} ${name}`);
    assert.equal((await explain(path)).result, result, `${path}: the question changed it`);
    const visit = await fetchRaw(server, path, { headers });
    assert.equal(visit.headers['x-nextjs-cache']?.join().toLowerCase(), result === 'none' ? undefined : result, path);
    return first;
  };

  // While the app sleeps, the server knows it alone.
  const home = await check('/', 'hit', /the build made it/i, { page: '/' });
  assert.ok(home.tags.includes('posts') && home.ageSeconds >= 0, JSON.stringify(home));
  await check('/made', 'hit', /the build made it/i, { page: '/made', tags: [] });
  await check('/hi.txt', 'none', /file/);
  await check('/old', 'none', /307.*\/new/);
  assert.equal((await explain('/away')).result, 'none');
  await check('/api/hello', 'none', /API route/);

  await check('/me', 'none', /each visit/, { page: '/me' });
  await check('/user', 'none', /each visit/, { page: '/user' });
  await check('/api/now', 'none', /each visit/);
  // The page for "not found" is in the cache, and says so to the visitor.
  assert.match((await explain('/nope')).reason, /no page .*404/);

  // The time of the build is over by now, or soon.
  await new Promise((resolve) => setTimeout(resolve, 2100));
  await check('/timed', 'stale', /2 seconds/, { revalidateSeconds: 2 });
  for (const end = Date.now() + 10_000; (await explain('/timed')).ageSeconds >= 2; ) assert.ok(Date.now() < end, 'the refresh of the visit');

  const old = await shown(server, '/', headers);
  assert.equal((await fetchRaw(server, '/api/refresh?tag=posts', { method: 'POST', headers })).status, 200);
  await check('/', 'miss', /`posts`/);
  assert.notEqual(await shown(server, '/', headers), old);
  const fresh = await check('/', 'hit', /app made it/);
  assert.ok(fresh.ageSeconds < 60 && fresh.tags.includes('posts'), JSON.stringify(fresh));
  assert.equal((await fetchRaw(server, '/api/later', { method: 'POST', headers })).status, 200);
  await check('/', 'stale', /`posts`/);

  await check('/blog/new', 'miss', /no version/, { page: '/blog/[slug]' });
  await check('/blog/new', 'hit', /app made it/);
  await check('/short/a', 'hit', /the build made it/i, { page: '/blog/[slug]' });
  await check('/value', 'hit', /the build made it/i);

  // Each of them ran for its visit, and never for a question.
  for (const [name, count] of [['me', 1], ['user', 1], ['now', 1], ['hello', 1], ['blog', 1]]) {
    assert.equal(server.log.split(`ran ${name}`).length - 1, count, `${name}\n${server.log}`);
  }
  // Behind a proxy with TLS.
  assert.match((await explain('/secure')).reason, /leads to https:/);
  assert.equal(JSON.parse((await command('https://one.test/secure', '--json')).stdout).result, 'hit');
  // The other app, in words.
  const { stdout } = await command('http://two.test/');
  assert.match(stdout, /^http:\/\/two\.test\/: hit\n(.*\n)*  tags +posts\n/);
  assert.equal((await server.status()).apps[1].pid, null, 'nothing woke it');
  for (const [url, why] of [['http://none.test/', /no app/], ['/', /name the host/], ['ftp://one.test/', /address/]]) {
    await assert.rejects(command(url), ({ code, stderr }) => code === 1 && why.test(stderr), url);
  }
});
