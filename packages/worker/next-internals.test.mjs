// What the caches of `shareCache` do while an answer of the server is on its way. The store here is ours; the rest is Next.js.
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, beforeEach, test } from 'node:test';
import { explainCache, shareCache } from './next-internals.mjs';
import { BEHIND } from './store.mjs';

const oracle = join(import.meta.dirname, '../../compat/oracle');
const skip = !existsSync(join(oracle, 'node_modules/next')) && 'the oracle is not installed: scripts/oracle.sh install';
const require = createRequire(join(oracle, 'package.json'));
const folder = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
after(() => rmSync(folder, { recursive: true, force: true }));

const puts = [];
/** The time of what we shared last under each key. */
const times = new Map();
const values = new Map();
/** Another server has something new. */
let forget;
let answer;
/** Whether Redis takes what we share. */
let isThere = true;
let handlers;
let fetchCache;
let tagsManifest;
before(() => {
  if (skip) return;
  require('next/dist/build/adapter/setup-node-env.external.js');
  ({ tagsManifest } = require('next/dist/server/lib/incremental-cache/tags-manifest.external.js'));
  const store = { get: () => answer(), put: async (key, at, age, value) => (times.set(key, at), values.set(key, value), isThere && Boolean(puts.push(key))) };
  shareCache(require, { builtAt: 0, maxMemoryCacheSize: 5e7 }, folder, (onForget) => ((forget = onForget), store));
  handlers = globalThis[Symbol.for('@next/cache-handlers')];
  fetchCache = new handlers.FetchCache({ fs: require('next/dist/server/lib/node-fs-methods.js').nodeFs, flushToDisk: false, serverDistDir: folder, revalidatedTags: [], maxMemoryCacheSize: 5e7 });
});
beforeEach(() => puts.splice(0));

const page = (html, tag) => ({ kind: 'PAGES', html, pageData: {}, headers: tag ? { 'x-next-cache-tags': tag } : {}, status: 200 });
const context = { kind: 'PAGES', cacheControl: { revalidate: false } };
const behind = async () => ({ status: BEHIND, replaced: 0 });
/** The handler asks, then `meanwhile` happens, and then the answer comes. */
async function during(ask, meanwhile, result) {
  let go;
  const wait = new Promise((resolve) => (go = resolve));
  answer = async () => {
    await wait;
    return result;
  };
  const asked = ask();
  await new Promise((resolve) => setTimeout(resolve, 10));
  await meanwhile();
  go();
  const found = await asked;
  answer = behind;
  return found;
}

test('CAC-8 an older answer does not replace what this server made meanwhile', { skip }, async () => {
  const old = { lastModified: Date.now() - 500, value: page('old'), cacheControl: { revalidate: false } };
  const found = await during(() => fetchCache.get('/a', context), () => fetchCache.set('/a', page('new'), context), { status: 1, replaced: 0, value: old });
  assert.equal(found.value.html, 'new');
  assert.equal((await fetchCache.get('/a', context)).value.html, 'new');
});

test('CAC-8 a page whose tag expires while we ask is not shared', { skip }, async () => {
  answer = behind;
  await fetchCache.set('/b', page('old', 'posts'), context);
  // As after a message that anything can be new.
  const { default: FileSystemCache } = require('next/dist/server/lib/incremental-cache/file-system-cache.js');
  FileSystemCache.memoryCache.set('/b', { ...FileSystemCache.memoryCache.get('/b'), lastModified: Date.now() - 100 });
  puts.splice(0);
  await during(() => fetchCache.get('/b', context), () => tagsManifest.set('posts', { expired: Date.now() - 10 }), { status: BEHIND, replaced: 0 });
  assert.deepEqual(puts, []);
});

test('CAC-8 nobody gets or shares a page of which only a part is on disk', { skip }, async () => {
  const { default: FileSystemCache } = require('next/dist/server/lib/incremental-cache/file-system-cache.js');
  const { nodeFs } = require('next/dist/server/lib/node-fs-methods.js');
  const wait = () => new Promise((resolve) => setTimeout(resolve, 20));
  let reads = 0;
  const fs = {
    ...nodeFs,
    // As a slow disk does it: the file is empty at first, and one part comes after the other.
    async writeFile(file, data) {
      await nodeFs.writeFile(file, '');
      if (!file.endsWith('.meta')) await wait();
      await nodeFs.writeFile(file, data);
    },
    async readFile(...args) {
      reads++;
      const data = await nodeFs.readFile(...args);
      await wait();
      return data;
    },
  };
  const memory = FileSystemCache.memoryCache;
  const visit = async (cache) => (await cache.get('/d', context))?.value.html;
  answer = behind;
  try {
    for (const hasMemory of [false, true]) {
      FileSystemCache.memoryCache = hasMemory ? memory : undefined;
      const cache = new handlers.FetchCache({ fs, flushToDisk: true, serverDistDir: folder, revalidatedTags: [], maxMemoryCacheSize: hasMemory ? 5e7 : 0 });
      await cache.set('/d', page('one'), context);
      // A visit while the page is written.
      const written = cache.set('/d', page('two'), context);
      await new Promise((resolve) => setTimeout(resolve, 5));
      assert.equal(await visit(cache), 'two');
      await written;
      // A page is written while somebody reads the old one, which is no more in memory.
      memory.remove('/d');
      reads = 0;
      const visited = visit(cache);
      while (reads === 0) await new Promise((resolve) => setImmediate(resolve));
      await cache.set('/d', page('three'), context);
      // With memory it sees that this server made a newer one meanwhile.
      assert.equal(await visited, hasMemory ? 'three' : 'two');
      assert.equal(await visit(cache), 'three');
      // Two at once: the last one stays, all of it.
      await Promise.all([cache.set('/d', page('four'), context), cache.set('/d', page('five'), context)]);
      memory.remove('/d');
      assert.equal(await visit(cache), 'five');
    }
  } finally {
    FileSystemCache.memoryCache = memory;
  }
});

const value = (text, timestamp, tags = []) => Promise.resolve({ value: new Response(text).body, tags, stale: 300, timestamp, expire: 3600, revalidate: 900 });
const read = async (entry) => entry && new Response(entry.value).text();

test("CAC-8 the same for a value of 'use cache'", { skip }, async () => {
  const { DefaultCache } = handlers;
  const old = { value: { bytes: Buffer.from('old'), tags: [], stale: 300, timestamp: Date.now() - 500, expire: 3600, revalidate: 900 } };
  assert.equal(await read(await during(() => DefaultCache.get('a'), () => DefaultCache.set('a', value('new', Date.now())), { status: 1, replaced: 0, value: old })), 'new');
  assert.equal(await read(await DefaultCache.get('a')), 'new');

  // Not known as the newest: Redis was away when it was made.
  isThere = false;
  await DefaultCache.set('b', value('old', Date.now() - 100, ['news']));
  isThere = true;
  puts.splice(0);
  const found = await during(() => DefaultCache.get('b'), () => tagsManifest.set('news', { expired: Date.now() - 10 }), { status: BEHIND, replaced: 0 });
  assert.equal(found, undefined);
  assert.deepEqual(puts, []);
});

test("CAC-8 a value of 'use cache' that this server made meanwhile is old when the app wanted a newer one", { skip }, async () => {
  const { DefaultCache } = handlers;
  isThere = false;
  // Not known as the newest, so it asks.
  await DefaultCache.set('d', value('old', Date.now() - 500));
  isThere = true;
  const found = await during(() => DefaultCache.get('d'), () => DefaultCache.set('d', value('newer', Date.now() - 200)), { status: BEHIND, replaced: Date.now() - 100 });
  assert.equal(await read(found), undefined);
});

test('CAC-8 a page that does not get to the disk still gets to the others, and never a part of it', { skip }, async () => {
  const { default: FileSystemCache } = require('next/dist/server/lib/incremental-cache/file-system-cache.js');
  const { nodeFs } = require('next/dist/server/lib/node-fs-methods.js');
  /** What happens to the large file of a page. The small ones still fit. */
  let write = nodeFs.writeFile;
  const fs = { ...nodeFs, writeFile: (file, data) => (file.endsWith('.html') ? write(file, data) : nodeFs.writeFile(file, data)) };
  const memory = FileSystemCache.memoryCache;
  answer = behind;
  try {
    for (const hasMemory of [false, true]) {
      FileSystemCache.memoryCache = hasMemory ? memory : undefined;
      const key = `/full/${hasMemory}`;
      const options = { flushToDisk: true, serverDistDir: folder, revalidatedTags: [], maxMemoryCacheSize: hasMemory ? 5e7 : 0 };
      const cache = new handlers.FetchCache({ fs, ...options });
      await cache.set(key, page('the old page'), context);
      times.clear();
      write = async (file, data) => {
        await nodeFs.writeFile(file, data.slice(0, 5));
        throw Object.assign(new Error('no space left on device'), { code: 'ENOSPC' });
      };
      const start = Date.now();
      // Next.js logs it.
      await assert.rejects(cache.set(key, page('the new page'), context), /no space/);
      assert.ok(times.get(`page:${key}`) >= start - 1, 'the others do not hear of it');
      assert.equal(values.get(`page:${key}`).value.html, 'the new page');
      memory.remove(key);
      times.clear();
      assert.equal(await cache.get(key, context), null);
      assert.equal(times.size, 0, 'a part of it is shared');

      // The process ends while it writes: what another one finds then.
      write = nodeFs.writeFile;
      await cache.set(key, page('the old page'), context);
      let go;
      const wait = new Promise((resolve) => (go = resolve));
      let isWriting = false;
      write = async (file, data) => {
        await nodeFs.writeFile(file, data.slice(0, 5));
        isWriting = true;
        await wait;
        await nodeFs.writeFile(file, data);
      };
      const written = cache.set(key, page('the new page'), context);
      while (!isWriting) await new Promise((resolve) => setImmediate(resolve));
      await new Promise((resolve) => setTimeout(resolve, 20));
      memory.remove(key);
      assert.equal(await new FileSystemCache({ fs: nodeFs, ...options }).get(key, context), null);
      go();
      await written;
      memory.remove(key);
      assert.equal((await cache.get(key, context)).value.html, 'the new page');
    }
  } finally {
    FileSystemCache.memoryCache = memory;
  }
});

test('CAC-8 a version that is too large for the memory replaces the one that is there', { skip }, async () => {
  const large = 'x'.repeat(5e7 + 1);
  const { nodeFs } = require('next/dist/server/lib/node-fs-methods.js');
  const { default: FileSystemCache } = require('next/dist/server/lib/incremental-cache/file-system-cache.js');
  const cache = new handlers.FetchCache({ fs: nodeFs, flushToDisk: true, serverDistDir: folder, revalidatedTags: [], maxMemoryCacheSize: 5e7 });
  answer = behind;
  await cache.set('/e', page('small'), context);
  FileSystemCache.memoryCache.get('/e').lastModified -= 1000;
  times.clear();
  const start = Date.now();
  await cache.set('/e', page(large), context);
  assert.ok(times.get('page:/e') >= start - 1, 'shared with the time of the old one');
  assert.equal((await cache.get('/e', context)).value.html.length, large.length);

  const { DefaultCache } = handlers;
  await DefaultCache.set('e', value('small', Date.now() - 500));
  await DefaultCache.set('e', value(large, Date.now()));
  // It is nowhere then, and Redis has it.
  assert.equal(await read(await DefaultCache.get('e')), undefined);
  // The same with one of another server.
  await DefaultCache.set('f', value('small', Date.now() - 500));
  forget('value:"f"');
  const other = { value: { bytes: Buffer.from(large), tags: [], stale: 300, timestamp: Date.now(), expire: 3600, revalidate: 900 } };
  answer = async () => ({ status: 1, replaced: 0, value: other });
  for (let visit = 0; visit < 2; visit++) assert.equal((await read(await DefaultCache.get('f'))).length, large.length);
  answer = behind;
});

test('OBS-2 no request gets the cache of a question', { skip }, async () => {
  const [own, other] = [{ name: 'own' }, { name: 'other' }];
  for (const last of [undefined, own]) for (const meanwhile of [undefined, other]) {
    globalThis.__incrementalCache = last;
    const seen = [];
    const routeModule = {
      handleResponse() {},
      // As `RouteModule.getIncrementalCache`, which waits before it puts its cache there.
      async getIncrementalCache() {
        await new Promise((resolve) => setTimeout(resolve, 50));
        const cache = { get: async () => (seen.push(globalThis.__incrementalCache), null) };
        globalThis.__incrementalCache = cache;
        queueMicrotask(() => seen.push(globalThis.__incrementalCache));
        return cache;
      },
      getResponseCache: () => ({ getCacheContext: () => ({}) }),
    };
    const req = {};
    await new Promise((resolve, reject) => {
      explainCache(require, routeModule, req, (error, found) => (error ? reject(error) : resolve(found)));
      routeModule.handleResponse({ req, cacheKey: '/a' });
      // Another request, which waits for nothing of this one.
      if (meanwhile) setTimeout(() => (globalThis.__incrementalCache = meanwhile), 10);
    });
    assert.deepEqual([...seen, globalThis.__incrementalCache], Array(3).fill(meanwhile ?? last));
  }
});

test('CAC-8 a 404 that stays because the app failed is not a new one', { skip }, async () => {
  answer = behind;
  // `retainPreviousCacheEntry` in server/response-cache/index.ts: 3 to 30 seconds.
  const retained = { kind: 'PAGES', cacheControl: { revalidate: 3, expire: undefined } };
  await fetchCache.set('/c', null, context);
  assert.equal(puts.length, 1, 'a new one is for all');
  assert.equal((await fetchCache.get('/c', context)).value, null);
  await fetchCache.set('/c', null, retained);
  assert.equal(puts.length, 1);
});
