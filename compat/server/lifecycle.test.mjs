// How the server starts, restarts and stops its worker. Each test has a server of its own, so they
// run at the same time.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { build, cleanup, fetchRaw, nextRs, skip, workers } from './harness.mjs';

let dir;
before(async () => {
  if (!skip) dir = await build('fixtures/apps/basic');
}, { timeout: 120_000 });
after(cleanup);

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
    assert.equal(await server.stop(), 0);
  });

  test('RUN-1 a crashed worker starts again, and other requests do not fail', { skip }, async () => {
    const server = await nextRs(dir);
    await fetchRaw(server, '/api/crash', { method: 'POST' });
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert.equal((await fetchRaw(server, '/hi.txt')).status, 200);
    assert.equal((await fetchRaw(server, '/dash')).status, 200);
    assert.match(server.log, /the worker stopped: exit code 7/);
    assert.equal(await server.stop(), 0);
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
    assert.equal(await exit, 0);
    assert.throws(() => process.kill(pid, 0), /ESRCH/);
  });

  test('BLD-2 a build runs elsewhere, without the source of the app', { skip }, async (t) => {
    const elsewhere = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
    t.after(() => rmSync(elsewhere, { recursive: true, force: true }));
    cpSync(join(dir, '.next-rs'), join(elsewhere, '.next-rs'), { recursive: true, verbatimSymlinks: true });
    const server = await nextRs(elsewhere);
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
    assert.deepEqual({ ...env, cwd: undefined }, { file: 'yes', secret: 'hunter2', ours: null, node: 'production', cwd: undefined });
    await fetchRaw(server, '/api/crash', { method: 'POST' });
    await server.stop();
    assert.doesNotMatch(server.log, /hunter2/);
  });
});
