// The one place where the worker uses internals of Next.js (docs/prd.md, rule 3).
import { join } from 'node:path';
import { parse } from 'node:querystring';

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
