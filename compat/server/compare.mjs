// Compares the answers of two servers. A difference is a failure unless it is listed here.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';
import { fetchRaw, isBun } from './harness.mjs';

/** Reviewed differences. Each has a reason; anything else must be equal. */
const IGNORED_HEADERS = new Set([
  'date', // The time.
  'connection', 'keep-alive', 'transfer-encoding', // About one connection, not the response.
  'content-length', // We send it where next start sends chunks.
]);

function normalize(response) {
  const headers = {};
  for (const [name, values] of Object.entries(response.headers)) {
    if (IGNORED_HEADERS.has(name)) continue;
    // One list or several lines, repeated names: the same meaning (RFC 9110, 5.3). `next start`
    // sends x-nextjs-prerender twice.
    const list = name === 'set-cookie' ? values : values.flatMap((v) => (['vary', 'allow', 'x-nextjs-prerender'].includes(name) ? v.split(/,\s*/) : [v]));
    const set = [...new Set(list)];
    if (set.length > 0) headers[name] = set.sort();
  }
  // The digest of an error covers its stack, and so the folder of the server's files.
  const text = response.body.replace(/(digest\\*":\\*")\d+/g, '$1id');
  // A random id for each render (`metadata.tsx`).
  const body = text.replace(/"[\w-]{21}([vm]\\*")/g, '"id$1');
  return { status: response.status, headers, body };
}

/**
 * Reviewed differences of Bun 1.5.0 itself. `next start` on Bun has each of them too, compared with
 * `next start` on Node (docs/testing.md, "The worker on Bun").
 */
function allowBun(node, bun) {
  // `Response.json()` names the encoding, which JSON always has.
  if (bun.headers['content-type']?.[0] === 'application/json;charset=utf-8') bun.headers['content-type'] = ['application/json'];
  // `new Response('text')` has no type. The handler of Next.js then does not think of compression either.
  if (!bun.headers['content-type'] && node.headers['content-type']?.[0] === 'text/plain;charset=UTF-8') {
    delete node.headers['content-type'];
    node.headers.vary = node.headers.vary?.filter((name) => name !== 'Accept-Encoding');
  }
  // The key of `unstable_cache` has the source text of the function, which Bun formats in its own way. So
  // it does not find what the build cached, and calls the function once more.
  for (const r of [node, bun]) r.body = r.body.replace(/stamp \d+/g, 'stamp');
  // The parts of a page that streams come in another order. All of them must be there.
  if (/__next_f/.test(bun.body)) for (const r of [node, bun]) r.body = r.body.split(/(?=<script|<div hidden|<\/body>)/).sort().join('\n');
}

/** Equal, with a short message: a diff of two whole pages takes seconds and helps nobody. */
export function assertSame(ours, theirs, name) {
  const [a, b] = [normalize(theirs), normalize(ours)];
  if (isBun) allowBun(a, b);
  for (const header of IGNORED_FOR[name] ?? []) for (const r of [a, b]) delete r.headers[header];
  const lines = ({ status, headers }) => [`status: ${status}`, ...Object.entries(headers).map(([k, v]) => `${k}: ${v.join(', ')}`)];
  const [want, got] = [lines(a), lines(b)];
  const wrong = [...want.filter((l) => !got.includes(l)).map((l) => `- ${l}`), ...got.filter((l) => !want.includes(l)).map((l) => `+ ${l}`)];
  if (wrong.length > 0) assert.fail(`${name ?? ''} differs from next start (-):\n${wrong.join('\n')}`);
  if (a.body === b.body) return;
  let at = 0;
  while (a.body[at] === b.body[at]) at++;
  const near = (text) => JSON.stringify(text.slice(Math.max(0, at - 60), at + 100));
  assert.fail(`the bodies differ at ${at}:\nnext start: ${near(a.body)}\nnext-rs:    ${near(b.body)}`);
}

/** Reviewed differences of one request, by its method and path. */
const IGNORED_FOR = {
  // `next start` finds a page under such a spelling and then has no route for it. We send the answer for
  // any missing page, which no cache may keep.
  ...Object.fromEntries(['/priv%61te', '/d%61sh', '/pl%61in', '/ap%69/echo', '/favicon%2Eico', '/robots%2Etxt', '/_next/data/BUILD/leg%61cy.json', '/base/%61bout/', '/_not-found'].map((path) => [`GET ${path}`, ['cache-control']])),
  // The client router loads the page again after a 404, whatever it says.
  'GET /_next/data/BUILD/isr/none.json': ['x-nextjs-matched-path'],
};

/** What the client router sends with `next-url: /`. */
const NEXT_URL_HASH = createHash('sha256').update('0,0,0,/').digest('base64url').slice(0, 16);

/** The same requests to `next start` and to next-rs. `BUILD` and `NEXT_URL_HASH` in a path are filled in. */
export async function compare(t, app, [a, b], requests) {
  const buildId = readFileSync(join(app, '.next/BUILD_ID'), 'utf8');
  await Promise.all(requests.map(([method, path, headers = {}, body]) => {
    const name = `${method} ${path} ${Object.entries(headers).map((h) => h.join('=')).join(' ')}`.trim();
    return t.test(name, async () => {
      const target = path.replace('BUILD', buildId).replace('NEXT_URL_HASH', NEXT_URL_HASH);
      const [wanted, got] = await Promise.all([a, b].map((s) => fetchRaw(s, target, { method, headers, body })));
      // zlib of Node and ours make other bytes of the same text.
      for (const r of [wanted, got]) if (r.headers['content-encoding']?.[0] === 'gzip') r.body = gunzipSync(r.raw).toString();
      // The echo shows the port of each server. The number of a module, as in `I[37457,`, can be the same.
      got.body = got.body.replace(new RegExp(`(?<![\\[\\d])${b.port}(?!\\d)`, 'g'), a.port);
      // Our connection to the worker is another one.
      wanted.body = wanted.body.replace('"connection":"close",', '');
      assertSame(got, wanted, `${method} ${path}`);
    });
  }));
}

/** What a page for errors answers when a client does not just want to read it. */
export const methods = (paths) => paths.flatMap((path) => [
  ...['HEAD', 'POST', 'OPTIONS', 'PUT'].map((method) => [method, path]),
  ...[['GET', 'image'], ['HEAD', 'image'], ['POST', 'image'], ['OPTIONS', 'report'], ['GET', 'new-kind'], ['GET', 'empty']].map(([method, dest]) => [method, path, { 'sec-fetch-dest': dest }]),
]);
