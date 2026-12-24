// Runs the built Next.js handlers of one app. The next-rs server starts it, on Node or Bun:
//
//   node worker.mjs <build-dir> <http-socket> <control-socket>
//
// HTTP requests arrive over <http-socket>. The header x-next-rs says what to run, as URL-encoded JSON:
// { run: <file of the handler>, authority: <host:port for request.url>, status, headers, query }.
// `headers` and `query` are lists of [name, value]. The server removes any copy a client sent. Messages for the server go over <control-socket>:
// a 4-byte big-endian length, then JSON (crates/next-rs-protocol/src/control.rs).
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { connect } from 'node:net';
import { join, resolve } from 'node:path';
import { prepare, watchRevalidation } from './next-internals.mjs';

const PROTOCOL = 2;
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
  // A moment later, because the same signal may be on its way.
  setTimeout(() => signals.has(name) || process.emit(name, name), 50);
}

const [buildDir, httpSocket, controlSocket] = process.argv.slice(2).map((p) => resolve(p));
const manifest = JSON.parse(readFileSync(join(buildDir, 'next-rs-manifest.json'), 'utf8'));
const files = join(buildDir, 'files');
const projectDir = join(files, manifest.projectDir);

// Handlers find their manifests from the working directory, as under `next start`.
process.chdir(projectDir);
process.env.NODE_ENV ??= 'production';
createRequire(import.meta.url)('./env/index.cjs').loadEnvConfig(projectDir, false, { info() {}, error: console.error });

const require = createRequire(join(projectDir, 'package.json'));
prepare(require);
const control = connect(controlSocket);
const send = (message) => {
  const body = Buffer.from(JSON.stringify(message));
  const head = Buffer.alloc(4);
  head.writeUInt32BE(body.length);
  control.write(Buffer.concat([head, body]));
};

/** The tags that earlier workers revalidated. */
const revalidated = [];

const handlers = new Map();
/** The handler that a file exports, loaded on first use. */
function load(file) {
  let handler = handlers.get(file);
  if (!handler) {
    // A module with top-level await is a promise.
    handler = Promise.resolve(require(join(files, file))).then((m) => {
      watchRevalidation(require, revalidated, (tag, { stale, expired } = {}) => send({ type: 'cache.revalidateTag', tag, stale, expired }));
      return m.handler ?? m.default?.handler ?? m.default;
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
    .finally(() => background.delete(done));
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

/** The page for "not found", for handlers that ask for it (`notFound: true`). */
async function render404(req, res) {
  const { run, page } = manifest.notFound;
  res.statusCode = 404;
  // The client router wants the RSC data of the page, which only the handler makes.
  if (run && (!page || req.headers.rsc === '1')) return invoke(run, req, res, {});
  if (!page) return res.end('This page could not be found');
  sendPage(res, manifest.notFound);
}

const NO_STORE = 'private, no-cache, no-store, max-age=0, must-revalidate';

function isReadable(url) {
  try {
    decodeURIComponent(url.split('?', 1)[0]);
    return true;
  } catch {
    return false;
  }
}

/** The page for an error that a handler threw (`renderToResponseImpl` in server/base-server.ts). */
async function renderError(error, req, res) {
  const { run, own } = manifest.error;
  // A path that is not UTF-8 is an error of the client (`DecodeError`), whatever page it names.
  const isOurs = isReadable(req.url);
  res.statusCode = isOurs ? 500 : 400;
  if (!isOurs) res.removeHeader('vary');
  res.setHeader('cache-control', NO_STORE);
  const useOwn = own && isOurs;
  // `_error` runs also when it is not shown: its getInitialProps may report the error.
  if (useOwn && run) await invoke(run, req, res, { invokeError: error, customErrorRender: true });
  if (useOwn && own.page) return sendPage(res, own);
  const handler = (useOwn && own.run) || run;
  if (!handler) return res.end('Internal Server Error');
  await invoke(handler, req, res, { invokeError: isOurs ? error : undefined, customErrorRender: false });
}

/** As `url.parse(url, true).query`: a repeated name gives a list. */
function toQuery(pairs) {
  const query = Object.create(null);
  for (const [name, value] of pairs) query[name] = name in query ? [query[name], value].flat() : value;
  return query;
}

/** What the server says about each request. A second handler, for an error page, needs it too. */
const metas = new WeakMap();

async function invoke(file, req, res, meta) {
  const handler = await load(file);
  await handler(req, res, { waitUntil, requestMeta: { relativeProjectDir: '.', render404, ...metas.get(req), ...meta } });
}

/** Takes our message out of the request, so that the app never sees it. */
function takeMessage(req) {
  const text = req.headers[INVOKE_HEADER];
  delete req.headers[INVOKE_HEADER];
  // Node makes this object from `rawHeaders` on first use, and expects the full list then.
  delete req.headersDistinct[INVOKE_HEADER];
  req.rawHeaders.splice(req.rawHeaders.indexOf(INVOKE_HEADER), 2);
  return JSON.parse(decodeURIComponent(text));
}

// The server limits the headers of clients. Its own message comes on top, and has no such limit.
const server = createServer({ maxHeaderSize: 1024 * 1024 }, async (req, res) => {
  try {
    const { run, authority, status, headers, query } = takeMessage(req);
    // Before the handler runs, as `next start` does: a handler may keep or replace them.
    if (status) res.statusCode = status;
    for (const [name, value] of headers) res.appendHeader(name, value);
    // What the server of Next.js passes to a handler (`handleRequest` in server/base-server.ts).
    const initProtocol = req.headers['x-forwarded-proto']?.includes('https') ? 'https' : 'http';
    const meta = { hostname: authority.replace(/:\d+$/, ''), initProtocol, initURL: `${initProtocol}://${authority}${req.url}` };
    metas.set(req, meta);
    await invoke(run, req, res, query ? { query: toQuery(query) } : {});
  } catch (error) {
    console.error(error);
    if (res.headersSent) return res.destroy();
    try {
      await renderError(error, req, res);
    } catch (second) {
      console.error(second);
      if (res.headersSent) return res.destroy();
      res.statusCode = 500;
      res.end('Internal Server Error');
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
  while (background.size > 0) await Promise.all(background);
  process.exit(0);
}

let buffer = Buffer.alloc(0);
control.on('data', (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  while (buffer.length >= 4 && buffer.length >= 4 + buffer.readUInt32BE(0)) {
    const end = 4 + buffer.readUInt32BE(0);
    const message = JSON.parse(buffer.subarray(4, end).toString());
    buffer = buffer.subarray(end);
    if (message.type === 'tags') revalidated.push(...message.tags);
    // The server connects many times at once when it wakes us. The system lowers the number to its own limit.
    if (message.type === 'start') server.listen({ path: httpSocket, backlog: 4096 }, () => send({ type: 'ready' }));
    if (message.type === 'signal') onSignal(message.signal);
    if (message.type === 'drain') drain();
  }
});
// Without its server, a worker has no purpose.
control.on('close', () => process.exit(draining ? 0 : 1));
control.on('error', (error) => {
  console.error(`next-rs worker: control socket: ${error.message}`);
  process.exit(1);
});
send({ type: 'hello', protocol: PROTOCOL, pid: process.pid });
