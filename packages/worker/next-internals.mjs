// The one place where the worker uses internals of Next.js (docs/prd.md, rule 3).
import { AsyncLocalStorage } from 'node:async_hooks';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parse } from 'node:querystring';
import { BEHIND } from './store.mjs';

/** `getProperError`: an error page gets an error, whatever the app threw. */
export const properError = (require, thrown) => require('next/dist/lib/is-error').getProperError(thrown);

/**
 * What an earlier handler of the request found, for the one of the error page. That one sees an address
 * without the locale, and `prepare` in server/route-modules/route-module.ts reads the domain from it.
 */
export function earlierMeta(req) {
  const { isLocaleDomain } = req[Symbol.for('NextInternalRequestMeta')] ?? {};
  return isLocaleDomain ? { isLocaleDomain } : {};
}

/**
 * Sets the globals that every handler expects (`AsyncLocalStorage`, the crypto and date extensions).
 * The build traces this file into the output for adapters (build/adapter/build-complete.ts, 16.5.3),
 * and handlers load it too, but some load a module that needs the globals first.
 */
export function prepare(require) {
  require('next/dist/build/adapter/setup-node-env.external.js');
}

// `revalidatePath` and `revalidateTag` write to `tagsManifest`, the map that Next.js's own cache
// handlers share (server/lib/incremental-cache/tags-manifest.external, 16.5.3). The server must know,
// or it would keep serving the prerender that the build made. The public way is a `cacheHandler`,
// which replaces the whole cache: that is CAC-3 and CAC-4, in Phase 3, and removes this file.

let watched = false;
/** Adds what another worker revalidated, once an app loaded the module. */
let addEntry;

export function addTags(tags, earlier) {
  if (addEntry) for (const { tag, ...entry } of tags) addEntry(tag, entry);
  else earlier.push(...tags);
}

/**
 * Adds the tags that other workers revalidated, then calls `onTag` for each new one. Does nothing
 * until an app loads the module.
 */
export function watchRevalidation(require, earlier, onTag) {
  if (watched) return;
  let manifest;
  try {
    manifest = require('next/dist/server/lib/incremental-cache/tags-manifest.external.js').tagsManifest;
  } catch {
    return; // No output of this app uses it.
  }
  watched = true;
  const set = manifest.set;
  addEntry = (tag, entry) => set.call(manifest, tag, entry);
  addTags(earlier);
  manifest.set = function (tag, entry) {
    // No cache entry can have another kind of tag (`validateTags`).
    if (typeof tag === 'string') onTag(tag, entry);
    return set.call(this, tag, entry);
  };
}

/** The etag of a text, as `sendRenderResult` makes it. */
export const etagOf = (require, text) => require('next/dist/server/lib/etag.js').generateETag(text);

/** The entry of the Edge runtime: `getEdgeFunctionInfo` in server/next-server.ts, once. */
let edgeInfo;
function getEdgeInfo(require, distDir) {
  if (edgeInfo) return edgeInfo;
  const { name, files, wasm = [], assets = [], env } = require(join(distDir, 'server/middleware-manifest.json')).middleware['/'];
  const inside = (list) => list.map((binding) => ({ ...binding, filePath: join(distDir, binding.filePath) }));
  edgeInfo = { name, paths: files.map((file) => join(distDir, file)), wasm: inside(wasm), assets: inside(assets), env };
  return edgeInfo;
}

/**
 * Runs the middleware as `runMiddleware` in server/next-server.ts does. `url` has the address that it sees.
 * Gives its answer without a look at it: `{ status, headers, body, inferred }`.
 */
export async function runMiddleware(require, projectDir, manifest, { req, res, url, waitUntil }) {
  const { runtime, skipUrlNormalize, nextConfig, assetToken } = manifest.middleware;
  const distDir = join(projectDir, manifest.distDir);
  if (!skipUrlNormalize) {
    // `urlQueryToSearchParams` puts the values of one name together.
    const [path, search] = url.split(/\?(.*)/s);
    const query = new URLSearchParams();
    // All of them, as the page gets: without a word, Node stops after 1000.
    for (const [name, values] of Object.entries(parse(search, '&', '=', { maxKeys: 0 }))) for (const value of [values].flat()) query.append(name, value);
    url = query.size > 0 ? `${path}?${query}` : path;
  }
  // `signalFromNodeResponse`: the client went away.
  const aborted = new AbortController();
  res.once('close', () => res.writableFinished || aborted.abort());
  const hasBody = !['GET', 'HEAD'].includes(req.method);
  const request = { headers: req.headers, method: req.method, nextConfig, url, signal: aborted.signal, waitUntil };
  let result;
  if (runtime === 'edge') {
    const entry = getEdgeInfo(require, distDir);
    result = await require('next/dist/server/web/sandbox/index.js').run({
      distDir,
      name: entry.name,
      paths: entry.paths,
      edgeFunctionEntry: entry,
      // The server keeps the body for the page.
      request: { ...request, page: {}, body: hasBody ? { cloneBodyStream: () => req, finalize() {} } : undefined },
      useCache: true,
      clientAssetToken: assetToken,
    });
  } else {
    // With top-level await it is a promise.
    const m = await require(join(distDir, 'server/middleware.js'));
    result = await (m.default || m)({
      handler: m.proxy || m.middleware || m,
      request: { ...request, body: hasBody ? req : undefined },
      page: 'middleware',
    });
  }
  result.waitUntil?.catch((error) => console.error('Uncaught: middleware waitUntil errored', error));
  const { status, headers, body } = result.response;
  const { splitCookiesString } = require('next/dist/server/web/utils.js');
  const cookies = headers.getSetCookie().flatMap((cookie) => splitCookiesString(cookie));
  const others = [...headers].filter(([name]) => name !== 'set-cookie');
  return { status, headers: [...others, ...cookies.map((cookie) => ['set-cookie', cookie])], body, inferred: result.rewriteLocaleWasInferred === true };
}

/** Gives the caches in memory a limit, before a handler does it with the one of next.config. Gives the limit. */
export function limitMemory(require, bytes) {
  // With 0 in next.config it makes none. Here the handlers still ask for one, and get one that keeps nothing.
  const cache = require('next/dist/server/lib/incremental-cache/memory-cache.external.js').getMemoryCache(bytes || 1);
  if (bytes === 0) cache.set = () => false;
  const { createDefaultCacheHandler } = require('next/dist/server/lib/cache-handlers/default.js');
  globalThis[Symbol.for('@next/cache-handlers')] = { DefaultCache: createDefaultCacheHandler(bytes) };
  return bytes;
}

/** The cache of Next.js that stands behind each `FetchCache` of ours. */
const locals = new WeakMap();
/** Those of a question (OBS-2), which changes nothing for anybody. */
const onlyAsking = new WeakSet();

/** As `unstable_cache` and pages without a timer have no end. The server has the same limit. */
const MONTH = 30 * 24 * 60 * 60;

/**
 * Shares the caches of Next.js with other servers (CAC-8). Its own ones stay in front: they answer for everything that
 * no other server changed since. An app with a `cacheHandler` of its own does not get here: that one wins.
 *
 * `@next/cache-handlers` is where a host can put them (`IncrementalCache` in server/lib/incremental-cache/index.ts,
 * `initializeCacheHandlers` in server/use-cache/handlers.ts).
 */
export function shareCache(require, { builtAt, maxMemoryCacheSize }, distDir, open) {
  const FileSystemCache = require('next/dist/server/lib/incremental-cache/file-system-cache.js').default;
  const { areTagsExpired } = require('next/dist/server/lib/incremental-cache/tags-manifest.external.js');
  const { createDefaultCacheHandler } = require('next/dist/server/lib/cache-handlers/default.js');
  const { streamFromBuffer, streamToBuffer } = require('next/dist/server/stream-utils/node-web-streams-helper.js');
  /** The entries in our memory that are the newest of all servers. */
  let pages = new WeakSet();
  const values = new Set();
  /** The arguments of a function are in its key, so it can be long. */
  const short = (key) => createHash('sha256').update(key).digest('base64');
  /** Grows with each message that something changed. An answer from before it may be old. */
  let changes = 0;
  const store = open((key) => {
    changes++;
    if (key === undefined) {
      pages = new WeakSet();
      values.clear();
    } else if (key.startsWith('value:')) values.delete(short(key));
    else {
      const entry = FileSystemCache.memoryCache?.get(key.slice(key.indexOf(':') + 1));
      if (entry) pages.delete(entry);
    }
  });

  /** The time of each value of a page that we gave to Next.js. */
  const given = new WeakMap();
  /** The entries that Next.js keeps because it could not make a new one, with their real time. */
  const retained = new WeakMap();
  const give = (entry) => {
    if (entry?.value && entry.value.kind !== 'FETCH') given.set(entry.value, retained.get(entry) ?? entry.lastModified);
    return entry;
  };
  const nameOf = (kind, key) => `${kind === 'FETCH' ? 'fetch' : 'page'}:${key}`;
  const share = (key, isFetch, { lastModified, cacheControl, value }, isAsked) =>
    store.put(nameOf(isFetch && 'FETCH', key), lastModified, cacheControl?.expire ?? MONTH, { lastModified, cacheControl, value }, isAsked);
  /** Next.js puts bytes into these keys, and such a text has no UTF-8 (`encodeFormData` in server/use-cache). JSON does. */
  const valueName = (key) => `value:${JSON.stringify(key)}`;

  /** Whether an entry of another server is too old to show, as `FileSystemCache.get` sees it. */
  const isExpired = ({ value, lastModified }, ctx) => {
    const tags = value?.kind === 'FETCH' ? [...(ctx.tags ?? []), ...(ctx.softTags ?? [])] : value?.headers?.['x-next-cache-tags']?.split(',') ?? [];
    return areTagsExpired(tags, lastModified);
  };

  const manifest = prerenders(distDir);
  const drafts = notFoundKeys(require, distDir, manifest);
  /** Whether `res.revalidate()` made this request: `checkIsOnDemandRevalidate` in server/api-utils/index.ts. */
  const isOnDemand = (headers) => Boolean(manifest) && headers?.['x-prerender-revalidate'] === manifest.preview.previewModeId;

  /**
   * `FileSystemCache.set` writes the files of a page over the old ones, one by one. Under `next start` a visit can read
   * an empty page then, once. Here all servers would get it, and keep it. So for each key nobody reads while it is
   * written, and it is not written while somebody reads.
   */
  const reads = new Map();
  const writes = new Map();
  const readFiles = async (key, read) => {
    while (writes.has(key)) {
      // What is in memory is there at once, and all of it.
      if (FileSystemCache.memoryCache?.get(key)) break;
      await writes.get(key);
    }
    const all = reads.get(key) ?? new Set();
    const reading = read();
    reads.set(key, all.add(reading));
    try {
      return await reading;
    } finally {
      all.delete(reading);
      if (all.size === 0) reads.delete(key);
    }
  };
  const writeFiles = async (key, write) => {
    while (writes.has(key)) await writes.get(key);
    const writing = Promise.allSettled(reads.get(key) ?? []).then(write);
    const end = () => void writes.delete(key);
    writes.set(key, writing.then(end, end));
    return writing;
  };

  class FetchCache {
    #local;
    #writeFile;
    #isOnDisk;
    /** The `.meta` files of the pages that are written now, with what comes into them. */
    #metas = new Map();
    /** The page that was not found when this request asked, and whether another server has a page there. */
    #missing;
    #isAsked;
    constructor(ctx) {
      this.#isAsked = isOnDemand(ctx._requestHeaders);
      // A page of the build has no time but that of its file, and that can be when somebody copied the build.
      const stat = async (file) => ({ mtime: new Date(Math.min((await ctx.fs.stat(file)).mtime.getTime(), builtAt)) });
      this.#isOnDisk = ctx.flushToDisk;
      this.#writeFile = (file, data) => ctx.fs.writeFile(file, data);
      const writeFile = async (file, data) => {
        const meta = this.#metas.get(file);
        if (meta) return void (meta.text = data);
        await Promise.all([...this.#metas.values()].map(({ isEmpty }) => isEmpty));
        await this.#writeFile(file, data);
      };
      this.#local = new FileSystemCache({ ...ctx, fs: { ...ctx.fs, stat, writeFile } });
      locals.set(this, this.#local);
    }
    resetRequestCache() {
      this.#local.resetRequestCache();
    }
    /**
     * Writes a page so that nobody ever takes a part of it for the page, also when the disk is full or the process ends:
     * its `.meta` file is empty until all others are there, and without that one `FileSystemCache.get` finds nothing.
     */
    async #save(key, data, ctx) {
      // Without `isrFlushToDisk` Next.js writes nothing, and the files are those of the build.
      const file = this.#isOnDisk && ['PAGES', 'APP_PAGE', 'APP_ROUTE'].includes(data?.kind) && this.#local.getFilePath(`${key}.meta`, data.kind);
      const old = FileSystemCache.memoryCache?.get(key);
      const meta = {};
      if (file) {
        this.#metas.set(file, meta);
        // Without the file there is nothing to do, and without the right to write it the others stay as they are too.
        if (existsSync(file)) meta.isEmpty = this.#writeFile(file, '').catch(() => {});
      }
      try {
        // At once in memory, and then in the files.
        const saving = this.#local.set(key, data, ctx);
        // `LRUCache.set` does not take what is too large, and keeps the old one. Then only the files have the new one.
        if (old && FileSystemCache.memoryCache.get(key) === old) FileSystemCache.memoryCache.remove(key);
        await saving;
        if (meta.text !== undefined) await this.#writeFile(file, meta.text);
        this.#metas.delete(file);
      } finally {
        // After a failure `file` stays in `#metas`: Next.js does not wait for its other files, and this one can come late.
        await meta.isEmpty;
      }
    }
    revalidateTag(...args) {
      return this.#local.revalidateTag(...args);
    }
    /**
     * No entry. For a page of `notFoundRoutes` Next.js then makes one with the time of now (`IncrementalCache.get`), and
     * the 404 of the build would be newer than the page that somebody published. So it gets the entry from us.
     */
    #nothing(key, since, replaced) {
      if (!drafts.has(key)) return null;
      const isWrong = since < replaced;
      this.#missing = { key, isWrong };
      // With -1 the visit waits for a new version.
      return { value: null, lastModified: isWrong ? -1 : builtAt };
    }
    async get(key, ctx) {
      const local = await readFiles(key, () => this.#local.get(key, ctx));
      if (local && local.value === null) this.#missing = { key, isWrong: false };
      if (local && pages.has(local)) return give(local);
      const since = retained.get(local) ?? local?.lastModified ?? 0;
      const before = changes;
      const { status, replaced, value: remote } = await store.get(nameOf(ctx.kind, key), since);
      // What this server made while it asked can be newer.
      const own = FileSystemCache.memoryCache?.get(key);
      if (own && own !== local && (retained.get(own) ?? own.lastModified) >= Math.max(remote?.lastModified ?? 0, replaced)) return give(own);
      if (remote && !isExpired(remote, ctx)) {
        if (remote.value === null) this.#missing = { key, isWrong: false };
        FileSystemCache.memoryCache?.set(key, remote);
        if (changes === before) pages.add(remote);
        return give(remote);
      }
      // Another server made a newer version, which is lost.
      if (!local || since < replaced) return this.#nothing(key, since, replaced);
      // A tag of it can be old since we asked. Next.js looks at that itself, and the others must not get it.
      if (isExpired(local, ctx)) return give(local);
      if (status === BEHIND && !onlyAsking.has(this)) {
        // Redis was away when we made it, or lost it. What the build made, everybody has.
        if (since > builtAt && !retained.has(local)) await share(key, ctx.kind === 'FETCH', local);
        if (changes === before) pages.add(local);
      }
      return give(local);
    }
    async set(key, data, ctx) {
      const before = changes;
      if (given.has(data)) {
        // `retainPreviousCacheEntry` in server/response-cache/index.ts: the app failed, and keeps what it had for some
        // seconds. Another server may have made a new version, so this one is nothing for the others. And on disk it
        // would look new after a restart.
        const entry = { value: data, lastModified: Date.now(), cacheControl: ctx.cacheControl };
        retained.set(entry, given.get(data));
        FileSystemCache.memoryCache?.set(key, entry);
        if (changes === before) pages.add(entry);
        return;
      }
      // The same for a 404, which has no value to know it by. A page with such a short timer looks the same, and then
      // each server finds out itself that it is still not there.
      const { revalidate } = ctx.cacheControl ?? {};
      if (data === null && this.#missing?.key === key && revalidate >= 3 && revalidate <= 30) {
        if (this.#missing.isWrong) return;
        const entry = { value: null, lastModified: Date.now(), cacheControl: ctx.cacheControl };
        retained.set(entry, builtAt);
        FileSystemCache.memoryCache?.set(key, entry);
        if (changes === before) pages.add(entry);
        return;
      }
      let failure;
      const [own, written] = await writeFiles(key, async () => {
        // The others still get it when it does not get to the disk here.
        await this.#save(key, data, ctx).catch((error) => (failure = { error }));
        const entry = FileSystemCache.memoryCache?.get(key);
        const mine = entry?.value === data ? entry : undefined;
        // Without memory the file has the time. With another one, the next visit would find its own page too old.
        return [mine, mine ?? (data && this.#isOnDisk && !failure && (await this.#local.get(key, { ...ctx, kind: ctx.fetchCache ? 'FETCH' : ctx.kind })))];
      });
      const cacheControl = ctx.fetchCache ? undefined : ctx.cacheControl;
      const lastModified = written?.lastModified ?? Date.now();
      const isNewest = await share(key, ctx.fetchCache, { lastModified, cacheControl, value: data }, this.#isAsked);
      if (own && isNewest && changes === before) pages.add(own);
      // Next.js logs it.
      if (failure) throw failure.error;
    }
  }

  const local = createDefaultCacheHandler(maxMemoryCacheSize);
  /** `LRUCache.set` does not take what is too large, and keeps the old one. So that one has to go. */
  const dropOld = async (key, timestamp) => {
    const kept = await local.get(key);
    // To remove an entry the handler has only this (`evicted` in server/lib/cache-handlers/default.ts).
    if (kept && kept.timestamp < timestamp) await local.set(key, Promise.resolve({ ...kept, value: streamFromBuffer(Buffer.alloc(0)), expire: -1 }));
  };
  // The tags are not in the handler, and one without memory does not look at them. But Redis has values with tags.
  const tags = createDefaultCacheHandler(1);
  const know = (key) => {
    // Without memory nobody asks.
    if (maxMemoryCacheSize === 0) return;
    // The names of values that nobody asks for any more. To forget all costs one question for each.
    if (values.size > 50_000) values.clear();
    values.add(short(key));
  };
  const shareValue = (name, { value, ...entry }, bytes, isAsked) =>
    store.put(name, entry.timestamp, Math.min(entry.revalidate, entry.expire), { value: { ...entry, bytes } }, isAsked);
  /** Only pages and routes of the app folder have such values. */
  const isAskedNow = () => Boolean(require('next/dist/server/app-render/work-async-storage.external.js').workAsyncStorage.getStore()?.isOnDemandRevalidate);
  const DefaultCache = {
    async get(key) {
      const name = valueName(key);
      const own = await local.get(key);
      if (own && values.has(short(name))) return own;
      const before = changes;
      const { status, replaced, value: remote } = await store.get(name, own?.timestamp ?? 0);
      // What this server made while it asked can be newer.
      const latest = await local.get(key);
      if (latest && latest.timestamp > Math.max(own?.timestamp ?? 0, remote?.value.timestamp ?? 0) && latest.timestamp >= replaced) return latest;
      if (!remote) {
        // A tag of it can be old since we asked.
        if (own && (own.timestamp < replaced || areTagsExpired(own.tags, own.timestamp))) return undefined;
        if (!own || status !== BEHIND) return own;
        // As for a page: Redis was away when we made it, or lost it. With an old tag it is nothing for the others.
        const [mine, other] = own.value.tee();
        const isNewest = own.revalidate < 0 || (await shareValue(name, own, await streamToBuffer(other)));
        if (isNewest && changes === before) know(name);
        return { ...own, value: mine };
      }
      const { bytes, ...entry } = remote.value;
      const copy = () => Promise.resolve({ ...entry, value: streamFromBuffer(bytes) });
      // The handler of Next.js knows what is too old, but it may have no memory, or not enough.
      const judge = createDefaultCacheHandler(Number.MAX_SAFE_INTEGER);
      await judge.set(key, copy());
      const found = await judge.get(key);
      if (!found) return own;
      await local.set(key, copy());
      await dropOld(key, entry.timestamp);
      if (changes === before) know(name);
      return found;
    },
    async set(key, pending) {
      const before = changes;
      const isAsked = isAskedNow();
      const both = pending.then((entry) => {
        const [mine, other] = entry.value.tee();
        return { mine: { ...entry, value: mine }, other: { ...entry, value: other } };
      });
      // At once: whoever asks for the key now waits for it.
      const saved = local.set(key, both.then(({ mine }) => mine));
      try {
        const entry = (await both).other;
        const bytes = await streamToBuffer(entry.value);
        await saved;
        await dropOld(key, entry.timestamp);
        // It is made again for each request.
        if (entry.expire === 0) return;
        const isNewest = await shareValue(valueName(key), entry, bytes, isAsked);
        if (isNewest && changes === before) know(valueName(key));
      } catch {
        // The function failed, and Next.js says so. There is nothing to share.
        await saved;
      }
    },
    refreshTags: () => tags.refreshTags(),
    getExpiration: (names) => tags.getExpiration(names),
    updateTags: (names, durations) => tags.updateTags(names, durations),
  };
  globalThis[Symbol.for('@next/cache-handlers')] = { FetchCache, DefaultCache };
}

function prerenders(distDir) {
  try {
    return JSON.parse(readFileSync(join(distDir, 'prerender-manifest.json'), 'utf8'));
  } catch {
    // An app with only files has none.
  }
}

/** The keys of the pages that said "not found" during the build: `isRouteCacheOwner` in server/lib/route-cache-key.ts. */
function notFoundKeys(require, distDir, manifest) {
  if (!manifest?.notFoundRoutes?.length) return new Set();
  const { getRouteCacheKey } = require('next/dist/server/lib/route-cache-key.js');
  const { normalizeLocalePath } = require('next/dist/shared/lib/i18n/normalize-locale-path.js');
  const { i18n } = JSON.parse(readFileSync(join(distDir, 'required-server-files.json'), 'utf8')).config;
  const known = manifest.notFoundRoutes.filter((path) => manifest.routes[path]);
  return new Set(known.map((path) => getRouteCacheKey(path, { kind: 'PAGES', sourceRoute: manifest.routes[path].srcRoute ?? normalizeLocalePath(path, i18n?.locales).pathname })));
}

/** The newest time of a tag that makes an entry of `timestamp` old: `areTagsExpired` and `areTagsStale`. */
function changedTag(tagsManifest, tags, field, timestamp) {
  const now = Date.now();
  return tags.find((tag) => {
    const at = tagsManifest.get(tag)?.[field];
    return typeof at === 'number' && at > timestamp && (field === 'stale' || at <= now);
  });
}

/** What `FileSystemCache.get` does not give any more, because a tag expired: its tags and its time. */
async function lost(handler, key, kind) {
  try {
    const FileSystemCache = handler.constructor;
    const known = FileSystemCache.memoryCache?.get(key);
    if (known) return known;
    // `getRouteCacheKey`: the build has the name without the owner.
    const marker = key.indexOf('/$/');
    const body = kind === 'APP_ROUTE' ? '.body' : '.html';
    for (const name of marker === -1 ? [key] : [key, key.slice(marker + 2)]) {
      try {
        const file = handler.getFilePath(name + body, kind);
        const meta = JSON.parse(await handler.fs.readFile(file.slice(0, -body.length) + '.meta', 'utf8'));
        return { lastModified: meta.routeCacheLastModified ?? (await handler.fs.stat(file)).mtime.getTime(), value: { headers: meta.headers }, cacheControl: meta.cacheControl };
      } catch {
        // The other name, if there is one.
      }
    }
  } catch {
    // A handler of the app has no such thing.
  }
}

/**
 * Lets the handler of a file find the entry of a request in the cache as always, and calls `tell` with what is there
 * instead of using it (OBS-2). So nothing of the app runs. All handlers with a cache ask for it with `handleResponse`
 * (server/route-modules/route-module.ts), also when the page has no key because each visit makes it.
 */
const explained = new WeakSet();
export function explainCache(require, routeModule, req, tell) {
  questions.set(req, tell);
  if (explained.has(routeModule)) return;
  explained.add(routeModule);
  const { handleResponse } = routeModule;
  routeModule.handleResponse = function (args) {
    const answer = questions.get(args.req);
    if (!answer) return handleResponse.call(this, args);
    lookUp(require, this, args).then((found) => answer(undefined, found), answer);
    // The handler has nothing more to do.
    return new Promise(() => {});
  };
}
/**
 * Makes the cache that `unstable_cache` uses in an API route. `next start` makes one for each request
 * (`handleRequestImpl` in server/base-server.ts); pages and routes of the app folder make their own. With that of an
 * earlier request, one of `res.revalidate()` would find nothing (`isOnDemandRevalidate`).
 */
export function apiCache(require, projectDir, distDir) {
  const { RouteModule } = require('next/dist/server/route-modules/route-module.js');
  const { config } = require(join(projectDir, distDir, 'required-server-files.json'));
  const prerenderManifest = require(join(projectDir, distDir, 'prerender-manifest.json'));
  const routeModule = new RouteModule({ definition: { kind: 'PAGES_API', page: '/api', pathname: '/api' }, userland: {}, distDir, relativeProjectDir: '.' });
  return async ({ headers }) => {
    const cache = await routeModule.getIncrementalCache({ headers: { ...headers } }, config, prerenderManifest.preview, prerenderManifest, false);
    cache.resetRequestCache();
  };
}

/** `revalidateTags` in server/revalidation-utils.ts, for the cache handlers of the app. */
export async function purgeTags(require, routeModule, distDir, tags) {
  const { config } = require(join(distDir, 'required-server-files.json'));
  const prerenderManifest = require(join(distDir, 'prerender-manifest.json'));
  const req = { headers: {} };
  // Loads them all, once.
  const cache = await routeModule.getIncrementalCache(req, config, { previewModeId: 'none' }, prerenderManifest, false);
  const handlers = globalThis[Symbol.for('@next/cache-handlers-set')] ?? [];
  await Promise.all([cache.revalidateTag(tags), ...[...handlers].map((handler) => handler.updateTags?.(tags))]);
}

const asking = new AsyncLocalStorage();
let isHidden = false;
/**
 * `getIncrementalCache` puts its cache where `unstable_cache` finds it in the Pages Router, for whatever request asks
 * next. None may get that of a question, which stores nothing.
 */
function hideOurs() {
  if (isHidden) return;
  isHidden = true;
  let last = globalThis.__incrementalCache;
  Object.defineProperty(globalThis, '__incrementalCache', {
    configurable: true,
    enumerable: true,
    get: () => last,
    set(cache) {
      if (!asking.getStore()) last = cache;
    },
  });
}

/** Who waits for the answer, by request. */
const questions = new WeakMap();

async function lookUp(require, routeModule, { req, nextConfig, cacheKey, isFallback, previewProps, prerenderManifest, isRoutePPREnabled, isMinimalMode }) {
  if (!cacheKey) return { result: 'none' };
  const { tagsManifest } = require('next/dist/server/lib/incremental-cache/tags-manifest.external.js');
  hideOurs();
  const cache = await asking.run(true, () => routeModule.getIncrementalCache(req, nextConfig, previewProps, prerenderManifest, isMinimalMode));
  const handler = cache.cacheHandler;
  let raw, key;
  if (handler) {
    // One of the app can be the same object for all requests, so it stays as it is.
    if (locals.has(handler)) onlyAsking.add(handler);
    cache.cacheHandler = {
      // The entry has the time that `IncrementalCache.get` keeps to itself.
      async get(...args) {
        key = args[0];
        raw = await handler.get(...args);
        return raw;
      },
      // `IncrementalCache.get` stores what it finds in `notFoundRoutes`.
      async set() {},
    };
  }
  const context = routeModule.getResponseCache(req).getCacheContext(isRoutePPREnabled, isFallback);
  const entry = await cache.get(cacheKey, context);
  // As `ResponseCache.handleGet`: with -1 the visitor waits for a new version, as without any.
  const result = !entry || entry.isStale === -1 ? 'miss' : entry.isStale ? 'stale' : 'hit';
  const old = raw ?? (key && !entry ? await lost(locals.get(handler) ?? handler, key, context.kind) : undefined);
  const { lastModified } = old ?? {};
  const cacheControl = entry?.cacheControl ?? old?.cacheControl;
  const tags = old?.value?.headers?.['x-next-cache-tags']?.split(',') ?? [];
  const has = (field) => (lastModified > 0 && result !== 'hit' ? changedTag(tagsManifest, tags, field, lastModified) : undefined);
  return {
    result,
    lastModified: lastModified > 0 ? lastModified : undefined,
    revalidate: cacheControl?.revalidate || undefined,
    expire: cacheControl?.expire,
    tags,
    tag: has('expired') ?? has('stale'),
  };
}
