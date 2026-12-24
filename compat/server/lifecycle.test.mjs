// How the server starts, restarts and stops its worker. Each test has a server of its own, so they
// run at the same time.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { build, cleanup, fetchRaw, nextRs, nextStart, skip, workers } from './harness.mjs';

let dir;
before(async () => {
  if (!skip) dir = await build('fixtures/apps/basic');
}, { timeout: 120_000 });
after(cleanup);

/** `next start` exits with 128 + the signal (`server/lib/start-server.ts`), and so do we. */
const STOPPED = 143;

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** A copy of the build, for a test that changes its files. */
function copyBuild(t) {
  const elsewhere = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
  t.after(() => rmSync(elsewhere, { recursive: true, force: true }));
  cpSync(join(dir, '.next-rs'), join(elsewhere, '.next-rs'), { recursive: true, verbatimSymlinks: true, preserveTimestamps: true });
  return elsewhere;
}

/** Sends `text` as it is, and resolves with all that comes back before the server closes. */
function sendRaw(server, text) {
  return new Promise((resolve, reject) => {
    let answer = '';
    const socket = connect(server.port, '127.0.0.1', () => socket.write(text));
    socket.on('data', (data) => (answer += data));
    socket.on('error', reject);
    socket.on('close', () => resolve(answer));
  });
}

describe('lifecycle', { concurrency: 4 }, () => {
  test('CAC-1 no worker starts for files and prerenders', { skip }, async () => {
    const server = await nextRs(dir);
    const src = /\/_next\/static\/chunks\/[^"]+\.js/.exec((await fetchRaw(server, '/')).body)[0];
    for (const path of [src, '/hi.txt', '/docs/a', '/plain', '/old/1', '/nope', '/dash/']) await fetchRaw(server, path);
    await fetchRaw(server, '/?_rsc', { headers: { rsc: '1' } });
    assert.deepEqual(await workers(server), []);
    // And many requests at once start exactly one.
    const all = await Promise.all(Array.from({ length: 50 }, () => fetchRaw(server, '/dash')));
    assert.ok(all.every((r) => r.status === 200));
    assert.equal((await workers(server)).length, 1);
    assert.equal(await server.stop(), STOPPED);
  });

  test('RUN-1 a crashed worker starts again, and other requests do not fail', { skip }, async () => {
    const server = await nextRs(dir);
    await fetchRaw(server, '/api/crash', { method: 'POST' });
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert.equal((await fetchRaw(server, '/hi.txt')).status, 200);
    assert.equal((await fetchRaw(server, '/dash')).status, 200);
    assert.match(server.log, /the worker stopped: exit code 7/);
    assert.equal(await server.stop(), STOPPED);
  });

  test('RUN-1 a stop finishes the open requests and leaves no worker', { skip }, async () => {
    const server = await nextRs(dir);
    await fetchRaw(server, '/dash');
    const [pid] = await workers(server);
    let first;
    const started = new Promise((resolve) => (first = resolve));
    const slow = fetchRaw(server, '/slow', { onChunk: () => first() });
    await started;
    const exit = server.stop();
    assert.match((await slow).body, /late content/);
    assert.equal(await exit, STOPPED);
    assert.throws(() => process.kill(pid, 0), /ESRCH/);
  });

  test('BLD-2 a build runs elsewhere, without the source of the app', { skip }, async (t) => {
    const server = await nextRs(copyBuild(t));
    for (const path of ['/', '/dash', '/docs/new', '/legacy', '/old/2', '/api/hello', '/hi.txt']) {
      assert.equal((await fetchRaw(server, path)).status, 200, `${path}\n${server.log}`);
    }
  });

  test('RUN-3 RUN-4 a worker that runs out of heap starts again with more, up to the cap', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--memory-profile', 'compact', '--max-heap', '256'] });
    const fill = async (mib) => (await fetchRaw(server, `/api/fill?mib=${mib}`)).status;
    assert.equal(await fill(1), 200);
    assert.equal(await fill(150), 502);
    assert.equal(await fill(150), 200, server.log);
    assert.match(server.log, /ran out of heap at 128 MiB; the next worker gets 256 MiB/);
    assert.equal(await fill(400), 502);
    assert.equal(await fill(1), 200);
    assert.match(server.log, /needs more than its largest heap of 256 MiB\. Raise it with --max-heap/);
  });

  test('RUN-1 the exit code tells the signal, as that of next start does', { skip }, async () => {
    for (const [signal, code] of [['SIGTERM', 143], ['SIGINT', 130]]) {
      const servers = await Promise.all([nextStart(dir), nextRs(dir)]);
      assert.deepEqual(await Promise.all(servers.map((s) => s.stop(signal))), [code, code]);
    }
  });

  test('RUN-1 a burst of requests waits for the worker, however many they are', { skip }, async () => {
    const server = await nextRs(dir);
    const all = await Promise.all(Array.from({ length: 1500 }, (_, i) => fetchRaw(server, '/api/echo', i % 2 ? { method: 'POST', body: 'x' } : {})));
    const seen = Object.groupBy(all, (r) => r.status);
    assert.deepEqual(Object.keys(seen), ['201'], server.log.slice(0, 500));
  });

  test('RUN-1 a crash without a reader for the log does not stop the server', { skip }, async () => {
    const server = await nextRs(dir);
    server.child.stderr.destroy();
    server.child.stdout.destroy();
    for (let i = 0; i < 2; i++) {
      await fetchRaw(server, '/api/crash', { method: 'POST' });
      await pause(100);
      assert.equal((await fetchRaw(server, '/dash', { signal: AbortSignal.timeout(10_000) })).status, 200);
    }
  });

  test('RUN-1 a crashed worker stays down until a request needs it', { skip }, async () => {
    const server = await nextRs(dir);
    await Promise.all(Array.from({ length: 20 }, () => fetchRaw(server, '/dash')));
    await fetchRaw(server, '/api/crash', { method: 'POST' });
    await pause(600);
    assert.deepEqual(await workers(server), []);
  });

  test('RUN-1 a signal for the whole process group lets the open requests finish', { skip }, async () => {
    const server = await nextRs(dir);
    await fetchRaw(server, '/api/on-signal', { method: 'POST' });
    const [pid] = await workers(server);
    let first;
    const started = new Promise((resolve) => (first = resolve));
    const slow = fetchRaw(server, '/slow', { onChunk: () => first() });
    await started;
    process.kill(pid, 'SIGTERM');
    const exit = server.stop();
    assert.match((await slow).body, /late content/);
    assert.equal(await exit, STOPPED);
    assert.equal(server.log.match(/the app saw SIGTERM/g)?.length, 1, server.log);
  });

  test('RUN-1 the signal handlers of the app run once, at once', { skip }, async () => {
    const server = await nextRs(dir);
    await fetchRaw(server, '/api/on-signal', { method: 'POST' });
    let first;
    const started = new Promise((resolve) => (first = resolve));
    const slow = fetchRaw(server, '/slow', { onChunk: () => first() });
    await started;
    const exit = server.stop();
    await pause(400);
    // The request is still open.
    assert.equal(server.log.match(/the app saw SIGTERM/g)?.length, 1, server.log);
    await slow;
    await exit;
    assert.equal(server.log.match(/the app saw SIGTERM/g)?.length, 1, server.log);
  });

  test('RUN-1 a request that never ends delays a stop only for the drain timeout', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--drain-timeout', '1'] });
    const hanging = assert.rejects(fetchRaw(server, '/api/hang'));
    while (!(await fetchRaw(server, '/api/hang?state')).body.includes('waiting')) await pause(20);
    const began = Date.now();
    assert.equal(await server.stop(), STOPPED);
    await hanging;
    assert.ok(Date.now() - began < 4000, `${Date.now() - began} ms`);
  });

  test('CAC-1 what a crashed worker revalidated stays revalidated', { skip }, async (t) => {
    const server = await nextRs(copyBuild(t));
    const time = async () => /t=\d+/.exec((await fetchRaw(server, '/time')).body)[0];
    const old = await time();
    assert.equal((await fetchRaw(server, '/api/revalidate?path=/time', { method: 'POST' })).status, 200);
    await fetchRaw(server, '/api/crash', { method: 'POST' });
    await pause(100);
    const now = await time();
    assert.notEqual(now, old);
    assert.equal(await time(), now);
  });

  test('CAC-1 a restarted server knows that a page is not the one of the build', { skip }, async (t) => {
    const copy = copyBuild(t);
    const first = await nextRs(copy);
    const old = await fetchRaw(first, '/time');
    assert.equal((await fetchRaw(first, '/api/revalidate?path=/&type=layout', { method: 'POST' })).status, 200);
    // A file of the app folder has the same tag, and no function that could make it again.
    assert.equal((await fetchRaw(first, '/favicon.ico')).status, 200);
    const now = await fetchRaw(first, '/time');
    assert.notEqual(now.body, old.body);
    await first.stop();
    const second = await nextRs(copy);
    const again = await fetchRaw(second, '/time', { headers: { 'if-none-match': old.headers.etag[0] } });
    assert.deepEqual([again.status, again.headers.etag, again.body], [200, now.headers.etag, now.body]);
  });

  test('SEC-8 a client that sends its request too slowly gets 408', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--request-timeout', '1'] });
    const head = 'POST /api/echo HTTP/1.1\r\nhost: app.test\r\n';
    const [slow, broken] = await Promise.all([
      sendRaw(server, `${head}content-length: 10\r\n\r\nabc`),
      sendRaw(server, `${head}transfer-encoding: chunked\r\n\r\nnot a length\r\n`),
    ]);
    assert.match(slow, /^HTTP\/1\.1 408 /);
    assert.match(broken, /^HTTP\/1\.1 400 /);
    // A response has no such limit, and the server is fine.
    assert.equal((await fetchRaw(server, '/slow')).status, 200);
  });

  test('RUN-1 the server raises its limit of open files', { skip }, async () => {
    const server = await nextRs(dir, { files: 64 });
    const all = await Promise.all(Array.from({ length: 100 }, () => fetchRaw(server, '/slow')));
    assert.ok(all.every((r) => r.status === 200), server.log.slice(0, 500));
  });

  test('RUN-1 a server whose temporary folder was emptied makes a new one', { skip }, async (t) => {
    const temporary = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
    t.after(() => rmSync(temporary, { recursive: true, force: true }));
    const server = await nextRs(dir, { env: { TMPDIR: temporary } });
    const burst = async () => Promise.all(Array.from({ length: 30 }, () => fetchRaw(server, '/dash')));
    await fetchRaw(server, '/dash');
    const sockets = readdirSync(temporary);
    assert.equal(sockets.length, 1);
    rmSync(join(temporary, sockets[0]), { recursive: true });
    assert.ok((await burst()).every((r) => r.status === 200), server.log);
    assert.match(server.log, /lost its socket/);
  });

  test('RUN-2 a runtime that does not start gives 503 and a reason in the log', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--runtime', 'no-such-runtime'] });
    const response = await fetchRaw(server, '/dash');
    assert.equal(response.status, 503);
    assert.doesNotMatch(response.body, /no-such-runtime/);
    assert.match(server.log, /cannot start the runtime no-such-runtime/);
    assert.equal((await fetchRaw(server, '/')).status, 200);
  });

  test('SEC-1 the worker gets the environment of the app, and the log shows none of it', { skip }, async () => {
    const server = await nextRs(dir, { env: { SECRET: 'hunter2', NEXT_RS_PRIVATE: 'x' } });
    const env = JSON.parse((await fetchRaw(server, '/api/env')).body);
    assert.deepEqual({ ...env, cwd: undefined }, { file: 'yes', secret: 'hunter2', ours: null, node: 'production', port: String(server.port), origin: `http://127.0.0.1:${server.port}`, cwd: undefined });
    await fetchRaw(server, '/api/crash', { method: 'POST' });
    await server.stop();
    assert.doesNotMatch(server.log, /hunter2/);
  });
});
