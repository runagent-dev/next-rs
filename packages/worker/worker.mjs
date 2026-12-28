// Runs the built Next.js handlers of one app. The next-rs server starts it, on Node or Bun:
//
//   node worker.mjs <build-dir> <http-socket> <control-socket> [one-of-many] [store=<store-socket>] [memory-cache=<bytes>]
//
// With `one-of-many`, the server has other apps too. Then the variables of this process stay as they are,
// where otherwise a `$NAME` in one that a .env file of the app has too becomes a value, as under `next start`.
// And with NEXT_MANUAL_SIG_HANDLE the app ends its worker, and only that, within the drain timeout.
// With `memory-cache`, the caches of Next.js in memory have this limit, if the app does not set a lower one.
// With `store`, the app shares its cache with other servers over that socket (store.mjs).
//
// HTTP requests arrive over <http-socket>. The header x-next-rs says what to run, as URL-encoded JSON:
// { run: <file of the handler>, authority: <host:port for request.url>, status, headers, query,
// lists, params, refused, keepCookies, locale, defaultLocale }. `headers` and `query` are lists of [name, value]; `lists` names the parameters
// of the query that are lists; with `keepCookies`, those in `headers` stay when the handler sets others.
// With `explain`, nothing of the app runs: the answer is JSON that says what the cache has (`explainCache`).
// Or { purge: <tags>, run, authority } tells the cache handlers of the app that these tags are old.
// Or { middleware: <path and query>, authority } runs the middleware. Its answer is in x-next-rs too:
// { status, headers, inferred }, with the body as it is; `inferred` says that Next.js added the locale to a rewrite. Without this header the response is a page for an error. The server removes any copy a client sent. Messages for the server go over <control-socket>:
// a 4-byte big-endian length, then JSON (crates/next-rs-protocol/src/control.rs).
import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { connect } from 'node:net';
import { constants } from 'node:os';
import { join, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { addTags, apiCache, earlierMeta, etagOf, explainCache, limitMemory, prepare, properError, purgeTags, runMiddleware, shareCache, watchRevalidation } from './next-internals.mjs';
import { openStore } from './store.mjs';

const PROTOCOL = 5;
/** `DRAINED` in the same file: says that the server, not the app, ended this process. */
const DRAINED = 94;
/** `MAX_MESSAGE` in crates/next-rs-protocol/src/control.rs. */
const MAX_MESSAGE = 16 * 1024 * 1024;
const INVOKE_HEADER = 'x-next-rs';

// The server decides when this process stops, also when a signal reaches the whole process group or
// cgroup. First of all, because the signal can come while the app loads.
const signals = new Set();
for (const name of ['SIGINT', 'SIGTERM']) process.on(name, () => signals.add(name));

/**
 * The server got a signal. Runs the app's own handlers for it, as under `next start`, unless they
 * already ran because the signal reached this process too.
 */
function onSignal(name) {
  // Only our own listener: the app has none.
  if (process.listenerCount(name) === 1) {
    if (process.env.NEXT_MANUAL_SIG_HANDLE) send({ type: 'signal.unhandled' });
    return;
  }
  handled = new Promise((resolve) => {
    // A moment later, because the same signal may be on its way.
    setTimeout(() => {
      try {
        if (!signals.has(name)) process.emit(name, name, constants.signals[name]);
      } finally {
        resolve();
      }
    }, 50);
  });
}
/** Settles when the app has seen the last signal. */
let handled;

const [buildDir, httpSocket, controlSocket] = process.argv.slice(2, 5).map((p) => resolve(p));
const manifest = JSON.parse(readFileSync(join(buildDir, 'next-rs-manifest.json'), 'utf8'));
const files = join(buildDir, 'files');
const projectDir = join(files, manifest.projectDir);

// Handlers find their manifests from the working directory, as under `next start`.
process.chdir(projectDir);
process.env.NODE_ENV ??= 'production';
const flags = process.argv.slice(5);
const isOneOfMany = flags.includes('one-of-many');
const flag = (name) => flags.find((flag) => flag.startsWith(`${name}=`))?.slice(name.length + 1);
const [storeSocket, memoryLimit] = [flag('store'), flag('memory-cache')];
const given = isOneOfMany ? { ...process.env } : {};
// `@next/env` also looks for names in the values that a .env file uses, so it does not get to see a `$`.
const hidden = [];
for (const [name, value] of Object.entries(given)) {
  if (!value.includes('$')) continue;
  process.env[name] = `next-rs-${randomUUID()}`;
  hidden.push([process.env[name], value]);
}
createRequire(import.meta.url)('./env/index.cjs').loadEnvConfig(projectDir, false, { info() {}, error: console.error });
for (const [name, value] of Object.entries(process.env)) {
  const shown = hidden.reduce((text, [key, real]) => text.replaceAll(key, () => real), value);
  if (shown !== value) process.env[name] = shown;
}
Object.assign(process.env, given);

const require = createRequire(join(projectDir, 'package.json'));
prepare(require);
if (memoryLimit) manifest.maxMemoryCacheSize = limitMemory(require, Math.min(memoryLimit, manifest.maxMemoryCacheSize));
if (storeSocket) shareCache(require, manifest, join(projectDir, manifest.distDir), (onForget) => openStore(storeSocket, onForget));
const control = connect(controlSocket);
const send = (message) => {
  const body = Buffer.from(JSON.stringify(message));
  if (body.length > MAX_MESSAGE) return console.error(`next-rs worker: a cache tag of ${body.length} bytes is too long to share`);
  const head = Buffer.alloc(4);
  head.writeUInt32BE(body.length);
  control.write(Buffer.concat([head, body]));
};

/** The tags that earlier workers revalidated. */
const revalidated = [];

const handlers = new Map();
/** What a handler asks for the cache. */
const routeModules = new WeakMap();
/** The handler that a file exports, loaded on first use. */
function load(file) {
  let handler = handlers.get(file);
  if (!handler) {
    // A module with top-level await is a promise.
    handler = Promise.resolve(require(join(files, file))).then((m) => {
      watchRevalidation(require, revalidated, (tag, { stale, expired } = {}) => send({ type: 'cache.revalidateTag', tag, stale, expired }));
      const handler = m.handler ?? m.default?.handler ?? m.default;
      const routeModule = m.routeModule ?? m.default?.routeModule;
      if (routeModule) routeModules.set(handler, routeModule);
      return handler;
    });
    handlers.set(file, handler);
    // Try again next time: the failure may be one of start-up order (a database, for example).
    handler.catch(() => handlers.delete(file));
  }
  return handler;
}

const background = new Set();
function waitUntil(promise) {
  const done = Promise.resolve(promise)
    .catch((error) => console.error(error))
    .finally(() => {
      background.delete(done);
      if (background.size === 0) send({ type: 'waitUntil.end' });
    });
  // The server lets an idle app sleep. With this work it is not idle.
  if (background.size === 0) send({ type: 'waitUntil.start' });
  background.add(done);
}

/** Sends a page that the build rendered. */
function sendPage(res, { run, page }) {
  for (const [name, value] of Object.entries(page.headers)) res.setHeader(name, value);
  if (run) res.setHeader('x-nextjs-cache', 'HIT');
  if (manifest.poweredByHeader) res.setHeader('x-powered-by', 'Next.js');
  if (page.etag) res.setHeader('etag', page.etag);
  res.end(readFileSync(join(files, page.file)));
}

/** The pages for errors in the language of the request. */
const ofLocale = (req) => manifest.byLocale?.[metas.get(req).locale];

/** The page for "not found", for handlers that ask for it (`notFound: true`). */
async function render404(req, res) {
  const notFound = ofLocale(req)?.notFound ?? manifest.notFound;
  const { run, page } = notFound;
  res.statusCode = 404;
  // The handler knows whether the version of the build is still the current one.
  if (run) return invoke(run, req, res, {});
  if (!page) return sendText(res, 'This page could not be found');
  sendPage(res, notFound);
}

const NO_STORE = 'private, no-cache, no-store, max-age=0, must-revalidate';

/** As `DecodeError` of Next.js: a rewrite led to a path that nobody can decode. */
class NotDecodable extends Error {}

function isReadable(url) {
  try {
    decodeURIComponent(url.split('?', 1)[0]);
    return true;
  } catch {
    return false;
  }
}

/** The page for an error that a handler threw (`renderToResponseImpl` in server/base-server.ts). */
async function renderError(thrown, req, res, isBeforePage) {
  const error = properError(require, thrown);
  const { run } = manifest.error;
  const own = ofLocale(req)?.ownError ?? manifest.error.own;
  // A path that is not UTF-8 is an error of the client (`DecodeError`), whatever page it names.
  const isOurs = !(thrown instanceof NotDecodable) && isReadable(req.url);
  res.statusCode = isOurs ? 500 : 400;
  if (!isOurs) {
    res.removeHeader('vary');
    res.setHeader('cache-control', NO_STORE);
  }
  const useOwn = own && isOurs;
  // `_error` runs also when it is not shown: its getInitialProps may report the error.
  if (useOwn && run) {
    try {
      await invoke(run, req, res, { invokeError: error, customErrorRender: true });
    } catch (second) {
      // The page of the app may still work.
      console.error(second);
      if (res.headersSent) return res.destroy();
    }
  }
  // With a function the page can be made again, and only the function knows the current version.
  if (useOwn && own.page && !own.run) {
    // `renderError` in server/base-server.ts. The error of a page does not get there.
    if (isBeforePage) res.setHeader('cache-control', NO_STORE);
    return sendPage(res, own);
  }
  const handler = (useOwn && own.run) || run;
  if (!handler) return sendFailure(res, isBeforePage);
  await invoke(handler, req, res, { invokeError: isOurs ? error : undefined, customErrorRender: false });
}

/** What is left when no page can show the error. */
function sendFailure(res, isBeforePage) {
  if (isBeforePage) {
    // `renderErrorToResponseImpl` in server/base-server.ts. The error of a page does not get there.
    res.setHeader('cache-control', NO_STORE);
    res.setHeader('etag', etagOf(require, 'Internal Server Error'));
  }
  sendText(res, 'Internal Server Error');
}

function sendText(res, text) {
  res.setHeader('content-type', 'text/plain');
  res.end(text);
}

/**
 * As `url.parse(url, true).query`: a repeated name gives a list. `lists` are parameters such as
 * `:path*` of a rewrite, whose value has several segments or none.
 */
function toQuery(pairs, lists) {
  const query = Object.create(null);
  for (const [name, value] of pairs) {
    if (lists.includes(name)) {
      if (value !== '') query[name] = value.split('/');
    } else if (Array.isArray(query[name])) query[name].push(value);
    else query[name] = name in query ? [query[name], value] : value;
  }
  return query;
}

/** `res.revalidate()` of an API route: asks for the page through the server, which knows the routes. */
async function revalidate({ urlPath, headers, opts }) {
  // `next start` redirects such a path. As a relative URL it would name another server, which would get
  // the secret in the headers.
  if (/\\|\/\//.test(urlPath.split('?', 1)[0])) throw new Error('Invalid response 308');
  // `fetch` drops tabs and line ends, which would make such a path of `/<tab>/host`.
  const path = urlPath.replace(/[\0-\x20]/g, encodeURIComponent);
  const { status, headers: answer } = await fetch(process.env.__NEXT_PRIVATE_ORIGIN + path, { headers, redirect: 'manual' });
  if (answer.get('x-nextjs-cache') !== 'REVALIDATED' && status !== 200 && !(status === 404 && opts.unstable_onlyGenerated)) {
    throw new Error(`Invalid response ${status}`);
  }
}

/**
 * Node writes a head and a complete body as one text. A header value with other letters than ASCII
 * would arrive in the wrong encoding, so such a head goes first. The compression of `next start` does
 * the same, so without it the values arrive as they do there.
 */
function sendHeadFirst(res) {
  const { end } = res;
  res.end = function (...args) {
    const isPlain = (value) => /^[\0-\x7f]*$/.test(String(value));
    if (!this.headersSent && !Object.values(this.getHeaders()).every(isPlain)) this.write(Buffer.alloc(0));
    return end.apply(this, args);
  };
}

/** `patchSetHeaderWithCookieSupport` (server/lib/patch-set-header.ts) */
function keepCookies(res, headers) {
  const kept = headers.filter(([name]) => name === 'set-cookie').map(([, value]) => value);
  const { setHeader } = res;
  res.setHeader = function (name, value) {
    return setHeader.call(this, name, name.toLowerCase() === 'set-cookie' ? [...new Set([...kept, value].flat())] : value);
  };
}

/** Runs the middleware and sends its answer to the server, which knows what it means for the request. */
async function answerMiddleware(path, req, res, { initProtocol, initURL }, authority) {
  const { status, headers, body, inferred } = await runMiddleware(require, projectDir, manifest, {
    req,
    res,
    url: manifest.middleware.skipUrlNormalize ? initURL : `${initProtocol}://${authority}${path}`,
    waitUntil,
  });
  res.setHeader(INVOKE_HEADER, encodeURIComponent(JSON.stringify({ status, headers, inferred })));
  if (!body) return res.end();
  // The body can come later, or never.
  res.flushHeaders();
  await pipeline(body, res).catch((error) => {
    if (!res.destroyed) console.error(error);
    res.destroy();
  });
}

/** What the server says about each request. A second handler, for an error page, needs it too. */
const metas = new WeakMap();

const apiRoutes = new Set(Object.values(manifest.outputs).filter(({ kind }) => kind === 'pagesApi').map(({ run }) => run));
let prepareApi;

async function invoke(file, req, res, meta) {
  const handler = await load(file);
  if (apiRoutes.has(file)) await (prepareApi ??= apiCache(require, projectDir, manifest.distDir))(req);
  await handler(req, res, { waitUntil, requestMeta: { relativeProjectDir: '.', render404, revalidate, ...earlierMeta(req), ...metas.get(req), ...meta } });
}

async function answerPurge(file, tags, res) {
  try {
    await purgeTags(require, routeModules.get(await load(file)), join(projectDir, manifest.distDir), tags);
    res.end();
  } catch (error) {
    console.error(error);
    res.statusCode = 500;
    res.end(String(error?.message ?? error));
  }
}

/** Says what the cache has for a request, without the app. */
async function explain(file, req, res, meta) {
  const routeModule = routeModules.get(await load(file));
  if (!routeModule) throw new Error('this build has no cache to ask');
  const found = await new Promise((resolve, reject) => {
    explainCache(require, routeModule, req, (error, found) => (error ? reject(error) : resolve(found)));
    // It ends by itself only when it does not ask for the cache.
    invoke(file, req, res, meta).then(() => resolve(), reject);
  });
  if (!found || res.headersSent) return res.end();
  for (const name of res.getHeaderNames()) res.removeHeader(name);
  res.statusCode = 200;
  res.setHeader(INVOKE_HEADER, 'explained');
  res.end(JSON.stringify(found));
}

/** Removes a header in each place where the app can see it. */
function dropHeader(req, name) {
  delete req.headers[name];
  // Node makes this object from `rawHeaders` on first use, and expects the full list then.
  delete req.headersDistinct[name];
  // Names and values take turns, and a value of the client can be the same text.
  const at = req.rawHeaders.findIndex((text, i) => i % 2 === 0 && text.toLowerCase() === name);
  if (at >= 0) req.rawHeaders.splice(at, 2);
}

/** Takes our message out of the request, so that the app never sees it. */
function takeMessage(req) {
  const text = req.headers[INVOKE_HEADER];
  dropHeader(req, INVOKE_HEADER);
  return JSON.parse(decodeURIComponent(text));
}

// The server limits the headers of clients. Its own message comes on top, and has no such limit.
const server = createServer({ maxHeaderSize: 1024 * 1024 }, async (req, res) => {
  let isBeforePage = false;
  try {
    const { purge, middleware, run, authority, status, headers = [], query, lists, params, refused, keepCookies: keeps, explain: isQuestion, locale, defaultLocale, hasHost } = takeMessage(req);
    if (purge) return await answerPurge(run, purge, res);
    if (hasHost === false) dropHeader(req, 'host');
    if (manifest.compress) sendHeadFirst(res);
    // Before the handler runs, as `next start` does: a handler may keep or replace them.
    if (status) res.statusCode = status;
    // `false`: the server cannot decode them. `next start` finds that out before it sets any header.
    const isDecoded = params !== false;
    if (isDecoded) for (const [name, value] of headers) res.appendHeader(name, value);
    if (keeps) keepCookies(res, headers);
    // What the server of Next.js passes to a handler (`handleRequest` in server/base-server.ts).
    const initProtocol = req.headers['x-forwarded-proto']?.includes('https') ? 'https' : 'http';
    const meta = { hostname: authority.replace(/:\d+$/, ''), initProtocol, initURL: `${initProtocol}://${authority}${req.url}`, ...(locale && { locale, defaultLocale }) };
    metas.set(req, meta);
    isBeforePage = Boolean(middleware || refused);
    if (middleware) return await answerMiddleware(middleware, req, res, meta, authority);
    if (refused) throw new Error('To use a multi-match in the destination you must add `*` at the end of the param name to signify it should repeat. https://nextjs.org/docs/messages/invalid-multi-match');
    if (!isDecoded) throw new NotDecodable('Failed to decode a parameter of the path');
    await (isQuestion ? explain : invoke)(run, req, res, { ...(query && { query: toQuery(query, lists) }), ...(params && { params }) });
  } catch (error) {
    console.error(error);
    if (res.headersSent) return res.destroy();
    try {
      await renderError(error, req, res, isBeforePage);
    } catch (second) {
      console.error(second);
      if (res.headersSent) return res.destroy();
      res.statusCode = 500;
      sendFailure(res, isBeforePage);
    }
  }
});
// The server keeps its connections open and closes them itself. A timeout here could close one just
// as the server sends a request on it.
server.keepAliveTimeout = 0;
server.requestTimeout = 0;
server.headersTimeout = 0;

let draining = false;
/** Finishes the active requests and background work, then exits. */
async function drain() {
  if (draining) return;
  draining = true;
  const closed = new Promise((resolve) => server.close(resolve));
  server.closeIdleConnections();
  await closed;
  // Before the background work, which a handler of the app may add to.
  await handled;
  while (background.size > 0) await Promise.all(background);
  // Without a handler of the app for the signal, there is nothing to wait for.
  if (isOneOfMany && handled && process.env.NEXT_MANUAL_SIG_HANDLE) return;
  // Node writes to a full pipe later, and the exit does not wait for that.
  const written = [process.stdout, process.stderr].map((out) => out.writableLength > 0 && new Promise((resolve) => out.write('', resolve)));
  // A reader that is stuck holds up only an exit that has time: `next start` does not wait at all.
  const most = new Promise((resolve) => setTimeout(resolve, isOneOfMany ? 5000 : 1000));
  await Promise.race([Promise.all(written), most]);
  process.exit(DRAINED);
}

let buffer = Buffer.alloc(0);
control.on('data', (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  while (buffer.length >= 4 && buffer.length >= 4 + buffer.readUInt32BE(0)) {
    const end = 4 + buffer.readUInt32BE(0);
    const message = JSON.parse(buffer.subarray(4, end).toString());
    buffer = buffer.subarray(end);
    if (message.type === 'tags') {
      addTags(message.tags, revalidated);
      if (message.number) send({ type: 'tags.heard', number: message.number });
    }
    // The server connects many times at once when it wakes us. The system lowers the number to its own limit.
    if (message.type === 'start') server.listen({ path: httpSocket, backlog: 4096 }, () => send({ type: 'ready' }));
    if (message.type === 'signal') onSignal(message.signal);
    if (message.type === 'drain') drain();
  }
});
// Without its server, a worker has no purpose.
control.on('close', () => process.exit(draining ? DRAINED : 1));
control.on('error', (error) => {
  console.error(`next-rs worker: control socket: ${error.message}`);
  process.exit(1);
});
send({ type: 'hello', protocol: PROTOCOL, pid: process.pid });
