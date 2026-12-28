// How the server starts, restarts and stops its worker. Each test has a server of its own, so they
// run at the same time.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { build, cleanup, fetchRaw, isBun, nextRs, nextStart, skip, workers } from './harness.mjs';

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

/** A copy of the app next to it, for a test that lets `next start` change its files. */
function cpNext(t) {
  const copy = `${dir}-copy`;
  t.after(() => rmSync(copy, { recursive: true, force: true }));
  cpSync(dir, copy, { recursive: true, verbatimSymlinks: true, preserveTimestamps: true });
  return copy;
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

/** Waits until the worker that crashed is gone. A request that comes before gets 502, on a slow machine too. */
async function crashed(server) {
  const deadline = Date.now() + 10_000;
  while ((await workers(server)).length > 0) {
    assert.ok(Date.now() < deadline, `the worker still runs:\n${server.log}`);
    await pause(20);
  }
}

/** Until the app has the request for /api/hang. */
async function isHanging(server) {
  for (const began = Date.now(); !(await fetchRaw(server, '/api/hang?state')).body.includes('waiting'); await pause(20)) {
    assert.ok(Date.now() - began < 20_000, `no request arrived:\n${server.log}`);
  }
}

describe('lifecycle', { concurrency: 4 }, () => {
  test('CAC-1 no client gets a part of a page while res.revalidate() replaces it', { skip }, async (t) => {
    const server = await nextRs(copyBuild(t));
    // Each page, because the worker answers for it after the first time.
    for (const id of [1, 2, 3, 4, 5]) {
      const path = `/big/${id}`;
      const seen = [await fetchRaw(server, path)];
      let done = false;
      const clients = Array.from({ length: 4 }, async () => {
        while (!done) seen.push(await fetchRaw(server, path));
      });
      const answer = await fetchRaw(server, `/api/refresh?path=${path}`);
      done = true;
      await Promise.all(clients);
      seen.push(await fetchRaw(server, path));
      assert.equal(answer.status, 200);
      const versions = new Map();
      for (const { status, headers, body } of seen) {
        assert.equal(status, 200);
        const [, at] = /t=(\d+)/.exec(body) ?? [];
        assert.ok(at && body.includes(`end=${at}`), `${path}: ${body.length} bytes`);
        versions.set(at, new Set(versions.get(at)).add(headers.etag[0]));
      }
      assert.equal(versions.size, 2, 'the old version and the new one');
      for (const [at, etags] of versions) assert.equal(etags.size, 1, `${path} ${at}: ${[...etags]}`);
    }
  });

  test('RTE-5 the connections of a burst close when it is over', { skip }, async () => {
    const server = await nextRs(dir);
    await fetchRaw(server, '/dash');
    const [pid] = await workers(server);
    const open = () => readdirSync(`/proc/${pid}/fd`).length;
    const before = open();
    // The app waits for the end of each body. So all are open at one time, also on a busy machine.
    const burst = Array.from({ length: 200 }, () => {
      const req = request({ host: server.host, port: server.port, path: '/api/echo', method: 'POST', agent: false, headers: { 'transfer-encoding': 'chunked' } });
      req.write('x');
      const answered = once(req, 'response').then(([res]) => once(res.resume(), 'end').then(() => res.statusCode));
      return { req, answered };
    });
    const answers = Promise.all(burst.map(({ answered }) => answered));
    const all = async () => {
      // One uses the connection that `before` has.
      for (const end = Date.now() + 20_000; open() < before + 199; await pause(20)) assert.ok(Date.now() < end, `${open()} files, ${before} before`);
    };
    await Promise.race([all(), answers.then(() => assert.fail('no request may end before its body'))]);
    for (const { req } of burst) req.end();
    assert.deepEqual(new Set(await answers), new Set([201]));
    // Some traffic goes on.
    for (let i = 0; i < 16; i++) {
      await fetchRaw(server, '/dash');
      await pause(500);
    }
    assert.ok(open() < before + 20, `${open()} files, ${before} before`);
  });

  test('RTE-2 a request without a host is as in next start', { skip }, async () => {
    const [a, b] = await Promise.all([nextStart(dir), nextRs(dir)]);
    for (const head of ['GET /api/echo HTTP/1.1\r\nconnection: close', 'GET /api/echo HTTP/1.0', 'GET /hi.txt HTTP/1.0']) {
      const status = (text) => text.split('\r\n')[0].split(' ')[1];
      const [wanted, got] = await Promise.all([a, b].map((s) => sendRaw(s, `${head}\r\n\r\n`)));
      assert.equal(status(got), status(wanted), head);
      // Our name for the worker means nothing to the app.
      assert.doesNotMatch(got, /"host":"worker"/);
    }
  });

  test('CAC-1 no worker starts for files and prerenders', { skip }, async () => {
    const server = await nextRs(dir);
    const src = /\/_next\/static\/chunks\/[^"]+\.js/.exec((await fetchRaw(server, '/')).body)[0];
    for (const path of [src, '/hi.txt', '/docs/a', '/plain', '/old/1', '/nope', '/dash/', '/isr']) await fetchRaw(server, path);
    for (const path of ['/?_rsc', '/isr?_rsc']) await fetchRaw(server, path, { headers: { rsc: '1' } });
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
    await crashed(server);
    assert.equal((await fetchRaw(server, '/hi.txt')).status, 200);
    assert.equal((await fetchRaw(server, '/dash')).status, 200);
    assert.match(server.log, /the worker stopped: exit code 7/);
    assert.equal(await server.stop(), STOPPED);
  });

  test('RUN-1 a log that nobody reads does not hold up the stop', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--drain-timeout', '20'] });
    server.child.stderr.pause();
    await fetchRaw(server, '/api/flood?errors', { method: 'POST' });
    await new Promise((resolve) => setTimeout(resolve, 500));
    const began = Date.now();
    await server.stop();
    // Bun writes at once, so its worker is stuck and ends with the drain timeout, as before.
    if (!isBun) assert.ok(Date.now() - began < 6000, `${Date.now() - began} ms`);
  });

  test('RUN-1 the worker starts in the folder of the server, as relative paths in NODE_OPTIONS need', { skip: skip || (isBun && 'Bun does not read NODE_OPTIONS') }, async () => {
    // The harness starts the server in the root of the repository.
    const server = await nextRs(dir, { env: { NODE_OPTIONS: '--require=./package.json' } });
    assert.equal((await fetchRaw(server, '/dash')).status, 200, server.log);
  });

  test('RUN-1 requests wait for the worker also after many crashes', { skip }, async () => {
    const server = await nextRs(dir);
    for (let i = 0; i < 6; i++) {
      await fetchRaw(server, '/api/crash', { method: 'POST' });
      await crashed(server);
      assert.equal((await fetchRaw(server, '/dash')).status, 200, `after ${i + 1} crashes`);
    }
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

  test('RUN-3 RUN-4 a worker that runs out of heap starts again with more, up to the cap', { skip: skip || (isBun && 'Bun has no limit for its heap') }, async () => {
    const server = await nextRs(dir, { args: ['--memory-profile', 'compact', '--max-heap', '256'] });
    const fill = async (mib) => (await fetchRaw(server, `/api/fill?mib=${mib}`)).status;
    assert.equal(await fill(1), 200);
    assert.equal(await fill(150), 502);
    await crashed(server);
    assert.equal(await fill(150), 200, server.log);
    assert.match(server.log, /ran out of heap at 128 MiB; the next worker gets 256 MiB/);
    assert.equal(await fill(400), 502);
    await crashed(server);
    assert.equal(await fill(1), 200);
    assert.match(server.log, /needs more than its largest heap of 256 MiB\. Raise it with --max-heap/);
  });

  test('RUN-3 a memory profile says when the runtime cannot keep it', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--memory-profile', 'compact'] });
    assert.equal((await fetchRaw(server, '/api/fill?mib=150')).status, isBun ? 200 : 502);
    assert.equal(/Bun has no limit for its heap, so --memory-profile compact does nothing/.test(server.log), isBun, server.log);
  });

  test('RUN-1 the exit code tells the signal, as that of next start does', { skip }, async () => {
    for (const [signal, code] of [['SIGTERM', 143], ['SIGINT', 130]]) {
      const servers = await Promise.all([nextStart(dir), nextRs(dir)]);
      // `next start` says "ready" before it listens to signals.
      await Promise.all(servers.map((s) => fetchRaw(s, '/')));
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
      await crashed(server);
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

  test('RUN-1 the app sees the signal also when the server is idle', { skip }, async () => {
    for (const signal of ['SIGTERM', 'SIGINT']) {
      const seen = await Promise.all([nextStart(dir), nextRs(dir)].map(async (starting) => {
        const server = await starting;
        await fetchRaw(server, '/api/on-signal', { method: 'POST' });
        const code = await server.stop(signal);
        return [code, server.log.match(/the app saw .*/g)];
      }));
      assert.deepEqual(seen[1], seen[0]);
      assert.equal(seen[1][1].length, 1);
    }
  });

  test('RUN-1 with NEXT_MANUAL_SIG_HANDLE the app decides when to stop', { skip }, async () => {
    const env = { NEXT_MANUAL_SIG_HANDLE: 'true' };
    await Promise.all([nextStart(dir, { env }), nextRs(dir, { env })].map(async (starting) => {
      const server = await starting;
      // The first request loads the page, which can take longer than the app has after the signal.
      await fetchRaw(server, '/dash');
      await fetchRaw(server, '/api/on-signal?clean=3000', { method: 'POST' });
      const exit = server.stop();
      await pause(200);
      // Until then it answers.
      assert.equal((await fetchRaw(server, '/dash')).status, 200);
      assert.equal(await exit, 3);
      assert.match(server.log, /the app is clean/);
    }));
    // Without a handler in the app, and without a worker, the server stops as always.
    for (const path of ['/dash', '/hi.txt']) {
      const server = await nextRs(dir, { env });
      await fetchRaw(server, path);
      const began = Date.now();
      assert.equal(await server.stop(), STOPPED);
      assert.ok(Date.now() - began < 5000);
    }
  });

  test('RUN-1 an app that ends itself after a signal decides the exit code', { skip }, async () => {
    for (const [clean, code] of [['now', 0], ['100', 3]]) {
      let log = '';
      const codes = await Promise.all([nextStart(dir), nextRs(dir)].map(async (starting) => {
        const server = await starting;
        await fetchRaw(server, `/api/on-signal?clean=${clean}`, { method: 'POST' });
        // It never ends, so only the app can end the server before the drain timeout. A slow one can be over
        // before the app is clean, and then `next start` decides.
        const open = fetchRaw(server, '/api/hang').catch(() => {});
        await isHanging(server);
        const exit = await server.stop();
        await open;
        log += `${server.log}\n`;
        return exit;
      }));
      assert.deepEqual(codes, [code, code], `${codes}, not ${code}:\n${log}`);
    }
  });

  test('RUN-1 a signal for the whole cgroup while the worker starts loses no request', { skip }, async () => {
    const server = await nextRs(dir);
    const first = fetchRaw(server, '/dash');
    let pid;
    for (const began = Date.now(); !pid; [pid] = await workers(server)) assert.ok(Date.now() - began < 20_000, server.log);
    process.kill(pid, 'SIGTERM');
    const exit = server.stop();
    assert.equal((await first).status, 200, server.log);
    assert.equal(await exit, STOPPED);
  });

  test('RUN-1 a request that never ends delays a stop only for the drain timeout', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--drain-timeout', '1'] });
    const hanging = assert.rejects(fetchRaw(server, '/api/hang'));
    await isHanging(server);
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
    await crashed(server);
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

  test('CAC-2 one refresh runs for a page whose time is over, however many requests arrive', { skip }, async () => {
    // The refresh waits for a file, so that it cannot end before all have asked.
    const page = "import { existsSync } from 'node:fs';\nexport const revalidate = 3600;\nexport default async () => {\n  const gate = process.env.GATE;\n  while (gate && !existsSync(/* turbopackIgnore: true */ gate)) await new Promise((r) => setTimeout(r, 20));\n  globalThis.renders = (globalThis.renders ?? 0) + 1;\n  return <p>{`t=${Date.now()} n=${globalThis.renders};`}</p>;\n};\n";
    const app = await build('fixtures/apps/app-only', {
      prepare(folder) {
        mkdirSync(join(folder, 'app/timed'));
        writeFileSync(join(folder, 'app/timed/page.jsx'), page);
      },
    });
    for (const start of [nextStart, nextRs]) {
      // Two hours ago, for the file system cache of Next.js and for us.
      const cache = join(app, start === nextRs ? '.next-rs/files' : '.next');
      const old = new Date(Date.now() - 7_200_000);
      const files = readdirSync(cache, { recursive: true }).filter((file) => /route-cache.*\/timed\.(html|rsc|meta)$/.test(file));
      assert.ok(files.length >= 3, files.join());
      for (const file of files) utimesSync(join(cache, file), old, old);
      const gate = join(app, `gate-${start.name}`);
      const server = await start(app, { env: { GATE: gate } });
      const ask = async (headers) => {
        const { headers: own, body } = await fetchRaw(server, headers ? '/timed?_rsc' : '/timed', { headers });
        return [own['x-nextjs-cache'][0], own['cache-control'][0], /t=\d+ n=\d+/.exec(body)[0]].join('|');
      };
      const first = new Set(await Promise.all(Array.from({ length: 100 }, () => ask())));
      assert.equal(first.size, 1, [...first].join('\n'));
      const [stale] = first;
      assert.match(stale, /^STALE\|s-maxage=3600, stale-while-revalidate=31532400\|/);
      writeFileSync(gate, '');
      let now = stale;
      for (const end = Date.now() + 20_000; now.startsWith('STALE'); await pause(50)) {
        assert.ok(Date.now() < end, 'no refresh');
        now = await ask();
      }
      // The first render of this process, and the only one. The data of the page has the same version.
      assert.match(now, /^HIT\|.* n=1$/, start.name);
      assert.notEqual(now.split('|')[2], stale.split('|')[2]);
      assert.deepEqual(new Set(await Promise.all(Array.from({ length: 20 }, (_, i) => ask(i % 2 ? { rsc: '1' } : undefined)))), new Set([now]), start.name);
    }
  });

  /** What the timer made and what `unstable_cache` has. */
  const seen = async (server) => [/built at \d+/.exec((await fetchRaw(server, '/isr')).body)[0], /stamp (<!-- -->)?\d+/.exec((await fetchRaw(server, '/cached')).body)[0]];

  test('CAC-3 without extras a restart forgets a revalidation that nobody saw yet, as next start does', { skip }, async (t) => {
    for (const [start, app] of [[nextStart, cpNext(t)], [nextRs, copyBuild(t)]]) {
      const first = await start(app);
      const old = await seen(first);
      for (const path of ['/isr', '/cached']) assert.equal((await fetchRaw(first, `/api/revalidate?path=${path}`, { method: 'POST' })).status, 200);
      await first.stop();
      assert.deepEqual(await seen(await start(app)), old, start.name);
    }
  });

  test('CAC-3 with keep-revalidations a revalidation that nobody saw yet is still there after a restart', { skip }, async (t) => {
    // By hand: this is more than `next start` does, and the PRD asks for it.
    const args = ['--extras', 'keep-revalidations'];
    for (const signal of ['SIGTERM', 'SIGKILL']) {
      const copy = copyBuild(t);
      const first = await nextRs(copy, { args });
      const old = await seen(first);
      for (const path of ['/isr', '/cached']) assert.equal((await fetchRaw(first, `/api/revalidate?path=${path}`, { method: 'POST' })).status, 200);
      if (signal === 'SIGKILL') await pause(500);
      await first.stop(signal);
      const second = await nextRs(copy, { args });
      const now = await seen(second);
      for (const i of [0, 1]) assert.notEqual(now[i], old[i], signal);
      // Once is enough: the new version is the one that the next server finds.
      assert.deepEqual(await seen(second), now, signal);
      await second.stop();
      assert.deepEqual(await seen(await nextRs(copy, { args })), now, signal);
    }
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

  test('RUN-1 a replaced worker answers what is on its way to it', { skip }, async (t) => {
    const temporary = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
    t.after(() => rmSync(temporary, { recursive: true, force: true }));
    const server = await nextRs(dir, { env: { TMPDIR: temporary } });
    await fetchRaw(server, '/dash');
    const folder = join(temporary, readdirSync(temporary)[0]);
    // An open connection that had a request before, like those of the server.
    const name = readdirSync(folder).find((file) => file.includes('http'));
    const connection = connect(join(folder, name));
    t.after(() => connection.destroy());
    const closed = once(connection, 'close').then(() => 'closed');
    const ask = () => {
      const answer = Promise.race([once(connection, 'data'), closed]);
      connection.write('GET /dash HTTP/1.1\r\nhost: worker\r\n\r\n');
      return answer.then(String);
    };
    assert.match(await ask(), /^HTTP\/1\.1 /);
    await pause(100);
    rmSync(folder, { recursive: true });
    const all = Promise.all(Array.from({ length: 5 }, () => fetchRaw(server, '/dash')));
    for (const end = Date.now() + 10_000; !server.log.includes('lost its socket'); await pause(5)) assert.ok(Date.now() < end, server.log);
    // A request that the server sent before it knew, on a busy machine.
    await pause(200);
    assert.match(await ask(), /^HTTP\/1\.1 /);
    assert.ok((await all).every((r) => r.status === 200), server.log);
  });

  /** A server whose worker lost its socket, with a request that keeps the old worker busy. */
  async function withoutSocket(t, busy, build = dir, args = [], sign = undefined) {
    const temporary = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
    t.after(() => rmSync(temporary, { recursive: true, force: true }));
    const server = await nextRs(build, { args, env: { TMPDIR: temporary } });
    await fetchRaw(server, '/dash');
    const open = busy(server);
    await pause(100);
    // On a busy machine the request can take longer to the worker. `sign` is what the app logs then.
    for (const end = Date.now() + 10_000; sign && !server.log.includes(sign); await pause(20)) assert.ok(Date.now() < end, server.log);
    rmSync(join(temporary, readdirSync(temporary)[0]), { recursive: true });
    return [server, open];
  }

  test('RUN-1 requests with a body also get the new worker, whole', { skip }, async (t) => {
    const [server, slow] = await withoutSocket(t, (server) => fetchRaw(server, '/slow'));
    const post = (body) => fetchRaw(server, '/api/echo', { method: 'POST', body });
    const one = await post('first');
    assert.deepEqual([one.status, JSON.parse(one.body || '{}').body], [201, 'first'], server.log);
    const all = await Promise.all(Array.from({ length: 10 }, (_, i) => post('x'.repeat(i * 10_000))));
    assert.deepEqual(all.map((r) => JSON.parse(r.body).body.length), all.map((_, i) => i * 10_000));
    assert.match((await slow).body, /late content/);
  });

  test('CAC-1 the new worker hears what the old one still revalidates', { skip }, async (t) => {
    const build = copyBuild(t);
    const go = join(build, 'go');
    const [server, late] = await withoutSocket(t, (server) => fetchRaw(server, `/api/revalidate?path=/time&until=${encodeURIComponent(go)}`, { method: 'POST' }), build);
    const time = async () => /t=\d+/.exec((await fetchRaw(server, '/time')).body)[0];
    // The new worker loads the page before the revalidation.
    await Promise.all([fetchRaw(server, '/dash'), fetchRaw(server, '/dash')]);
    const old = await time();
    writeFileSync(go, '');
    assert.equal((await late).status, 200);
    await pause(100);
    assert.notEqual(await time(), old);
  });

  test('RUN-1 a stop waits for the work of a replaced worker', { skip }, async (t) => {
    const [server, done] = await withoutSocket(t, (server) => Promise.all([fetchRaw(server, '/api/later', { method: 'POST' }), fetchRaw(server, '/slow')]));
    // One more than the connections that the old worker may have left open.
    await Promise.all([1, 2, 3].map(() => fetchRaw(server, '/dash')));
    await done;
    await server.stop();
    await server.closed;
    assert.match(server.log, /lost its socket/);
    assert.match(server.log, /work ends/);
  });

  test('RUN-1 a worker that hangs does not stop the server from stopping', { skip }, async (t) => {
    // The old worker has more to tell than fits into the socket of the new one, which reads nothing.
    const [server, late] = await withoutSocket(t, (server) => fetchRaw(server, '/api/tags?n=600&size=1000&after=1500', { method: 'POST' }), dir, ['--drain-timeout', '1'], 'the tags wait');
    // One request can find an idle connection to the old worker. If the next one did too, it would hang the
    // worker that owes us the answer of `late`. Several at once need a new connection.
    for (const end = Date.now() + 10_000; !server.log.includes('lost its socket'); await pause(20)) {
      assert.ok(Date.now() < end, server.log);
      await Promise.all(Array.from({ length: 4 }, () => fetchRaw(server, '/dash')));
    }
    const hangs = fetchRaw(server, '/api/spin', { method: 'POST' }).catch(() => {});
    await late;
    await pause(300);
    const began = Date.now();
    assert.equal(await server.stop(), STOPPED);
    assert.ok(Date.now() - began < 5000);
    await hangs;
  });

  test('CAC-1 a tag that is not a text does not hide the next ones', { skip }, async (t) => {
    const server = await nextRs(copyBuild(t));
    const time = async () => /t=\d+/.exec((await fetchRaw(server, '/time')).body)[0];
    const old = await time();
    await fetchRaw(server, '/api/odd-tag', { method: 'POST' });
    await fetchRaw(server, '/api/revalidate?path=/time', { method: 'POST' });
    assert.notEqual(await time(), old);
  });

  test('CAC-1 many long tags do not stop the next worker', { skip }, async () => {
    const server = await nextRs(dir);
    assert.equal((await fetchRaw(server, '/api/tags?n=600&size=1000', { method: 'POST' })).status, 200);
    await pause(300);
    await fetchRaw(server, '/api/crash', { method: 'POST' });
    await crashed(server);
    assert.equal((await fetchRaw(server, '/dash')).status, 200, server.log.slice(-500));
  });

  test('CAC-1 what the app revalidates is new, whoever serves it', { skip }, async (t) => {
    const copies = [cpNext(t), copyBuild(t)];
    for (const server of [await nextStart(copies[0]), await nextRs(copies[1])]) {
      const time = async (path) => /t=\d+/.exec((await fetchRaw(server, path)).body)[0];
      const change = async (path, ask, method = 'POST') => {
        const old = await time(path);
        assert.equal(await time(path), old, path);
        const answer = await fetchRaw(server, ask, { method });
        assert.equal(answer.status, 200, `${path}: ${answer.body}`);
        // The first request after it may be the one that renders.
        assert.notEqual(await time(path), old, path);
      };
      await change('/manifest.webmanifest', '/api/revalidate?path=/manifest.webmanifest');
      const data = `/_next/data/${readFileSync(join(dir, '.next/BUILD_ID'), 'utf8')}/kept.json`;
      const before = (await fetchRaw(server, data)).body;
      await change('/kept', '/api/refresh?path=/kept');
      assert.notEqual((await fetchRaw(server, data)).body, before);
      // A page that says "not found" is an answer too.
      assert.equal((await fetchRaw(server, '/api/refresh?path=/old/none')).status, 200);
    }
  });

  test('RUN-2 a runtime that does not start gives 503 and a reason in the log', { skip }, async () => {
    const server = await nextRs(dir, { args: ['--runtime', 'no-such-runtime'] });
    const response = await fetchRaw(server, '/dash');
    assert.equal(response.status, 503);
    assert.doesNotMatch(response.body, /no-such-runtime/);
    // The log comes through another pipe, and can be later than the answer.
    for (const start = Date.now(); !server.log.includes('no-such-runtime') && Date.now() - start < 5000;) await pause(20);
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
