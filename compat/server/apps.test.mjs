// Many apps on one server: `next-rs serve`. Each test has a server of its own.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { once } from 'node:events';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, renameSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { networkInterfaces, tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { promisify } from 'node:util';
import { binary, build, cleanup, fetchRaw, nextRs, nextRsServe, skip, workers } from './harness.mjs';

let dir;
before(async () => {
  if (!skip) dir = await build('fixtures/apps/basic');
}, { timeout: 120_000 });
after(cleanup);

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** `count` apps, each with a copy of the build: `app0` at `app0.test` and so on. */
function copies(t, count, more = () => ({})) {
  const folder = mkdtempSync(join(tmpdir(), 'next-rs-test-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  return Array.from({ length: count }, (_, i) => {
    const copy = join(folder, `app${i}`);
    cpSync(join(dir, '.next-rs'), copy, { recursive: true, verbatimSymlinks: true, preserveTimestamps: true });
    return { name: `app${i}`, build: copy, hosts: [`app${i}.test`], ...more(i) };
  });
}

const isAlive = (pid) => {
  try {
    // A process that ended can wait for its parent to notice.
    return !/^State:\s+Z/m.test(readFileSync(`/proc/${pid}/status`, 'utf8'));
  } catch {
    return false;
  }
};

const get = (server, app, path, options = {}) => fetchRaw(server, path, { ...options, headers: { host: `${app}.test`, ...options.headers } });

/** Asks until `check` accepts the status of the app. */
async function until(server, name, check, ms = 15_000) {
  for (const deadline = Date.now() + ms; ; await pause(50)) {
    const app = (await server.status()).apps.find((a) => a.name === name);
    if (check(app)) return app;
    assert.ok(Date.now() < deadline, `${JSON.stringify(app)}\n${server.log}`);
  }
}

describe('many apps', { concurrency: 4 }, () => {
  test('APP-1 the host name selects the app, and an unknown one gets 404', { skip }, async (t) => {
    const [a, b] = copies(t, 2, (i) => ({ env: { SECRET: `of-${i}` } }));
    const server = await nextRsServe([{ ...a, hosts: ['app0.test', 'www.app0.test'] }, b]);
    const secret = async (host) => JSON.parse((await fetchRaw(server, '/api/env', { headers: { host } })).body).secret;
    for (const host of ['app0.test', 'www.app0.test', 'APP0.Test', 'app0.test:8080', 'app0.test.']) assert.equal(await secret(host), 'of-0', host);
    assert.equal(await secret('app1.test'), 'of-1');
    for (const host of ['app2.test', 'x.app0.test', 'localhost', '127.0.0.1', '']) {
      for (const path of ['/', '/hi.txt', '/api/env']) assert.equal((await fetchRaw(server, path, { headers: { host } })).status, 404, `${host}${path}`);
    }
  });

  test('APP-1 SEC-1 20 apps share no state and no environment', { skip, timeout: 120_000 }, async (t) => {
    const apps = copies(t, 20, (i) => (i === 0 ? {} : { env: { SECRET: `of-${i}` } }));
    const server = await nextRsServe(apps, { env: { SECRET: 'of-the-server', FROM_FILE: 'of-the-server' }, defaults: { memory_profile: 'compact' } });
    const answers = await Promise.all(apps.map(async ({ name }) => JSON.parse((await get(server, name, '/api/env')).body)));
    assert.equal((await workers(server)).length, 20);
    answers.forEach((answer, i) => assert.equal(answer.secret, i === 0 ? null : `of-${i}`));
    assert.ok(answers.every((a) => a.file !== 'of-the-server'));
    // The app finds itself at an address of its own, as if it were alone.
    assert.equal(new Set(answers.map((a) => a.port)).size, 20);
    // Some systems find `localhost` at ::1 first.
    if (Object.values(networkInterfaces()).flat().some((n) => n.address === '::1')) {
      for (const { port, secret } of answers.slice(1, 3)) assert.equal((await (await fetch(`http://[::1]:${port}/api/env`)).json()).secret, secret);
    }
    // What one app revalidates stays as it was in the others.
    const page = '/big/1';
    const old = (await get(server, 'app0', page)).body;
    assert.equal((await get(server, 'app0', `/api/refresh?path=${page}`)).status, 200);
    assert.notEqual((await get(server, 'app0', page)).body, old);
    for (const { name } of apps.slice(1)) assert.equal((await get(server, name, page)).body, old, name);
    assert.equal(await server.stop(), 143);
    // Neither the environment nor the log of the server has a secret.
    assert.doesNotMatch(server.log, /of-/);
  });

  test('APP-2 an idle app sleeps, still serves its files, and wakes again', { skip }, async (t) => {
    // Long enough that a busy machine can ask for the status before the app sleeps.
    const server = await nextRsServe(copies(t, 1), { defaults: { idle_timeout: '4s' } });
    assert.equal((await server.status()).apps[0].state, 'asleep');
    for (let round = 1; round <= 2; round++) {
      assert.equal((await get(server, 'app0', '/dash')).status, 200);
      const awake = (await server.status()).apps[0];
      assert.equal(awake.state, 'ready');
      assert.ok(awake.memoryBytes > 10e6, `${awake.memoryBytes} bytes`);
      const asleep = await until(server, 'app0', (app) => app.state === 'asleep');
      assert.deepEqual([asleep.wakes, asleep.crashes, asleep.memoryBytes, asleep.pid], [round, 0, 0, null]);
      assert.deepEqual(await workers(server), []);
      for (const path of ['/hi.txt', '/docs/a']) assert.equal((await get(server, 'app0', path)).status, 200);
      assert.equal((await server.status()).apps[0].state, 'asleep');
    }
  });

  test('APP-2 an app with an open response or unfinished background work is not idle', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 2), { defaults: { idle_timeout: '1s' } });
    const gone = new AbortController();
    const open = get(server, 'app0', '/api/hang', { signal: gone.signal }).catch(() => {});
    assert.equal((await get(server, 'app1', '/api/later', { method: 'POST' })).body, 'soon');
    await until(server, 'app0', (app) => app.state === 'ready');
    // The work of `after` goes on for 1.5 s, longer than the idle time, which starts when it ends.
    await until(server, 'app1', (app) => app.state !== 'ready');
    const asleep = Date.now();
    // The app says when, because a busy machine shows us its line late.
    const ends = Number(/\[app1\] work ends at (\d+)/.exec(server.log)?.[1]);
    assert.ok(asleep - ends >= 1000, `${asleep - ends} ms\n${server.log}`);
    const { state, activeRequests } = (await server.status()).apps[0];
    assert.deepEqual([state, activeRequests], ['ready', 1]);
    gone.abort();
    await open;
    await until(server, 'app0', (app) => app.state === 'asleep');
  });

  test('APP-2 requests at the moment when an app falls asleep do not fail', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1), { defaults: { idle_timeout: '200ms' } });
    for (let i = 0; i < 12; i++) {
      const answers = await Promise.all([0, 1, 2, 3].map(() => get(server, 'app0', '/dash')));
      assert.ok(answers.every((a) => a.status === 200), server.log);
      await pause(185 + i * 3);
    }
    const [app] = (await server.status()).apps;
    assert.ok(app.wakes > 1 && app.crashes === 0, JSON.stringify(app));
  });

  test('APP-2 a stream that has begun keeps the app awake', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1), { defaults: { idle_timeout: '200ms' } });
    const gone = new AbortController();
    let begun;
    const started = new Promise((resolve) => (begun = resolve));
    const open = get(server, 'app0', '/api/stream', { method: 'POST', signal: gone.signal, onChunk: () => begun() }).catch(() => {});
    await started;
    await pause(600);
    const [{ state, activeRequests, wakes }] = (await server.status()).apps;
    assert.deepEqual([state, activeRequests, wakes], ['ready', 1, 1]);
    gone.abort();
    await open;
    await until(server, 'app0', (app) => app.state === 'asleep');
  });

  test('APP-2 an app hears SIGTERM before it sleeps, as before a stop', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1), { defaults: { idle_timeout: '200ms' } });
    await get(server, 'app0', '/api/on-signal', { method: 'POST' });
    const { crashes } = await until(server, 'app0', (app) => app.state === 'asleep');
    assert.equal(crashes, 0);
    assert.equal(server.log.match(/\[app0\] the app saw SIGTERM 15/g)?.length, 1, server.log);
  });

  test('APP-2 what a worker started ends with it', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1), { defaults: { idle_timeout: '200ms' } });
    const child = async () => JSON.parse((await get(server, 'app0', '/api/child', { method: 'POST' })).body).pid;
    // An open request keeps the app awake while we look.
    const gone = new AbortController();
    const open = get(server, 'app0', '/api/hang', { signal: gone.signal }).catch(() => {});
    await until(server, 'app0', (app) => app.activeRequests === 1);
    const first = await child();
    assert.ok(isAlive(first));
    gone.abort();
    await open;
    await until(server, 'app0', (app) => app.state === 'asleep');
    assert.ok(!isAlive(first));
    // Also after a crash and at a stop. On a busy machine the app could fall asleep before it crashes.
    const cut = get(server, 'app0', '/api/hang').catch(() => {});
    await until(server, 'app0', (app) => app.activeRequests === 1);
    const second = await child();
    await get(server, 'app0', '/api/crash', { method: 'POST' });
    await until(server, 'app0', (app) => app.crashes === 1);
    await cut;
    const third = await child();
    for (const end = Date.now() + 5000; isAlive(second); await pause(20)) assert.ok(Date.now() < end);
    await server.stop();
    assert.ok(!isAlive(third));
  });

  test('APP-2 what a worker started also ends when the app stops itself, or did not start yet', { skip }, async (t) => {
    const [a, b, c] = copies(t, 3);
    // It starts a program and is never ready.
    const runtime = join(c.build, 'runtime.sh');
    writeFileSync(runtime, `#!/bin/sh\nsleep 120 &\necho $! > ${c.build}/child\nwait\n`, { mode: 0o755 });
    const server = await nextRsServe([a, b, { ...c, runtime, always_on: true }]);
    const { pid } = JSON.parse((await get(server, 'app0', '/api/child', { method: 'POST' })).body);
    await get(server, 'app0', '/api/on-signal?clean=now', { method: 'POST' });
    let begun;
    const started = new Promise((resolve) => (begun = resolve));
    // Its app ends at once at the signal, while the server still waits for this.
    const slow = get(server, 'app1', '/slow', { onChunk: () => begun() });
    await started;
    let child;
    for (const end = Date.now() + 5000; !child; await pause(20)) {
      assert.ok(Date.now() < end);
      child = existsSync(join(c.build, 'child')) && Number(readFileSync(join(c.build, 'child'), 'utf8'));
    }
    assert.ok(isAlive(pid) && isAlive(child));
    await server.stop();
    await slow;
    // The kernel needs a moment after the signal.
    await pause(100);
    assert.deepEqual([isAlive(pid), isAlive(child)], [false, false]);
  });

  test('APP-2 the last lines of an app are in the log when the server stops', { skip }, async (t) => {
    const apps = copies(t, 6);
    // More than a pipe holds, and just less: then an app ends before anybody has read its lines.
    for (const [count, lines] of [[2, 5000], [6, 1100]]) {
      let paused = Infinity;
      let server;
      // The server waits 5 s for a reader (SLOW_READER). On a busy computer our own pause can take longer
      // than that, and then the server is right to give up: such a round says nothing.
      for (let round = 0; round < 3 && paused >= 4500; round++) {
        server = await nextRsServe(apps.slice(0, count));
        for (let i = 0; i < count; i++) await get(server, `app${i}`, `/api/on-signal?lines=${lines}`, { method: 'POST' });
        // Also when the reader of the log is slow for a moment.
        const { stdout } = server.child;
        stdout.pause();
        const begin = performance.now();
        const stopped = server.stop();
        await pause(2000);
        stdout.resume();
        // The first text that arrives, or the end: only then does somebody read again.
        await Promise.race([once(stdout, 'data'), server.closed]);
        paused = performance.now() - begin;
        await stopped;
        await server.closed;
      }
      assert.ok(paused < 4500, `our pause took ${paused} ms`);
      const seen = apps.slice(0, count).map((_, i) => server.log.split(`[app${i}] last line `).length - 1);
      assert.deepEqual(seen, Array(count).fill(lines), `the lines of each app, after a pause of ${paused} ms`);
    }
  });

  test('APP-4 when nobody reads the log, other apps and the stop go on', { skip }, async (t) => {
    // With one thread, whatever waits holds up everything.
    const server = await nextRsServe(copies(t, 2), { env: { TOKIO_WORKER_THREADS: '1' }, defaults: { drain_timeout: '500ms' } });
    server.child.stderr.pause();
    await get(server, 'app0', '/api/flood?errors', { method: 'POST' });
    const pids = await workers(server);
    await get(server, 'app1', '/api/crash', { method: 'POST' });
    await pause(500);
    const signal = AbortSignal.timeout(5000);
    assert.equal((await get(server, 'app1', '/hi.txt', { signal })).status, 200);
    // The server's part of a start is the process. How long Next.js then takes to load is up to the machine.
    const dash = get(server, 'app1', '/dash');
    while ((await workers(server)).every((pid) => pids.includes(pid))) {
      assert.ok(!signal.aborted, 'no worker starts');
      await pause(20);
    }
    assert.equal((await dash).status, 200);
    pids.push(...(await workers(server)));
    server.child.kill('SIGTERM');
    for (const end = Date.now() + 8000; pids.some(isAlive); await pause(50)) assert.ok(Date.now() < end, 'a worker still runs');
    await server.exited;
  });

  test('APP-4 an app that fails again and again leaves nothing behind while nobody reads the log', { skip }, async (t) => {
    const [app] = copies(t, 1);
    const runtime = join(app.build, 'runtime.sh');
    // More than all the pipes on the way hold.
    writeFileSync(runtime, '#!/bin/sh\nhead -c 1000000 /dev/zero | tr "\\0" x | fold >&2\nexit 1\n', { mode: 0o755 });
    const server = await nextRsServe([{ ...app, runtime, always_on: true, start_timeout: '300ms' }]);
    server.child.stderr.pause();
    await until(server, 'app0', ({ crashes }) => crashes >= 7, 60_000);
    const fds = `/proc/${server.child.pid}/fd`;
    const pipes = () => readdirSync(fds).filter((fd) => {
      try {
        return readlinkSync(join(fds, fd)).startsWith('pipe:');
      } catch {
        return false; // Closed meanwhile.
      }
    }).length;
    // Those of the last starts go away a little later.
    for (const end = Date.now() + 10_000; pipes() > 3; await pause(50)) assert.ok(Date.now() < end, `${pipes()} pipes`);
  });

  test('RUN-1 with NEXT_MANUAL_SIG_HANDLE an app of many has the drain timeout to end itself', { skip }, async (t) => {
    const env = { NEXT_MANUAL_SIG_HANDLE: 'true' };
    const server = await nextRsServe(copies(t, 2, (i) => ({ env, idle_timeout: i ? '10m' : '300ms' })));
    for (const app of ['app0', 'app1']) await get(server, app, '/api/on-signal?clean=700', { method: 'POST' });
    await until(server, 'app0', (app) => app.state === 'asleep');
    assert.match(server.log, /\[app0\] the app is clean/);
    // One app does not decide when the server stops, nor how.
    assert.equal(await server.stop(), 143);
    await server.closed;
    assert.match(server.log, /\[app1\] the app is clean/);
  });

  test('APP-2 a stop does not wait for an app that asks itself while it falls asleep', { skip }, async (t) => {
    const env = { NEXT_MANUAL_SIG_HANDLE: 'true' };
    const server = await nextRsServe(copies(t, 1, () => ({ env, idle_timeout: '300ms' })), { defaults: { drain_timeout: '15s' } });
    await get(server, 'app0', '/api/on-signal?clean=2500&ask=/dash', { method: 'POST' });
    // Not the status, which takes a while on a busy machine.
    for (const end = Date.now() + 15_000; !server.log.includes('the app saw SIGTERM'); await pause(5)) assert.ok(Date.now() < end, server.log);
    const began = Date.now();
    await server.stop();
    assert.ok(Date.now() - began < 10_000, server.log);
    // The last lines can come after the exit.
    await server.closed;
    assert.match(server.log, /the app got 503\n.*the app is clean/);
  });

  test('APP-4 a program that keeps the output of a crashed app open does not hold up the next start', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 2));
    const crash = async (app, i) => {
      const began = Date.now();
      await get(server, app, '/api/crash?text=no%20end', { method: 'POST' });
      while (server.log.split(`[${app}] the worker stopped`).length <= i) await pause(5);
      return Date.now() - began;
    };
    // Beside an app without such a program, which has the same machine, however busy. The quickest of three: something
    // can hold up one of them, but the wait of a second would be in all.
    const [times, others] = [[], []];
    for (let i = 1; i <= 3; i++) {
      await Promise.all([get(server, 'app0', '/api/child?inherit', { method: 'POST' }), get(server, 'app1', '/dash')]);
      const [time, other] = await Promise.all([crash('app0', i), crash('app1', i)]);
      times.push(time);
      others.push(other);
    }
    assert.ok(Math.min(...times) - Math.min(...others) < 900, `${times} ms, and ${others} ms without the program`);
    // The next line in the log is that of another app, or ours.
    assert.match(server.log, /^\[app0\] no end$/m);
    // Nor one that goes on writing, which we do not end.
    const { pid } = JSON.parse((await get(server, 'app0', '/api/child?writes', { method: 'POST' })).body);
    t.after(() => process.kill(-pid, 'SIGKILL'));
    await get(server, 'app0', '/api/crash', { method: 'POST' });
    const began = Date.now();
    while (server.log.split('[app0] the worker stopped').length <= 4) await pause(5);
    assert.ok(Date.now() - began < 3000, `${Date.now() - began} ms`);
  });

  test('APP-2 a replaced worker that hangs ends after the drain timeout', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1), { defaults: { drain_timeout: '500ms' } });
    await get(server, 'app0', '/dash');
    const [pid] = await workers(server);
    const socket = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0').find((arg) => arg.endsWith('/http.sock'));
    process.kill(pid, 'SIGSTOP');
    rmSync(socket);
    // A connection that is still open goes to the old one.
    await pause(6000);
    assert.equal((await get(server, 'app0', '/dash')).status, 200);
    for (const end = Date.now() + 5000; isAlive(pid); await pause(50)) assert.ok(Date.now() < end, server.log);
    assert.equal((await workers(server)).length, 1);
  });

  test('SEC-1 a value of an env_file stays as it is, also when a .env file of the app has the name', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1, () => ({ env: { FROM_FILE: 'pa$HOME', SECRET: 'pa$HOME' } })));
    const { file, secret } = JSON.parse((await get(server, 'app0', '/api/env')).body);
    assert.deepEqual([file, secret], ['pa$HOME', 'pa$HOME']);
  });

  test('SEC-1 a $ in an env_file stays also in what a .env file of the app makes of it', { skip }, async (t) => {
    const values = ['pa$HOME', '$FROM_FILE', 'pa\\$HOME', 'pa$&word'].flatMap((value) => [value, value]);
    const apps = copies(t, values.length, (i) => ({ env: { FROM_FILE: values[i] } }));
    for (const [i, { build }] of apps.entries()) {
      const { projectDir } = JSON.parse(readFileSync(join(build, 'next-rs-manifest.json'), 'utf8'));
      // One file has both, or `.env` uses what `.env.production` has.
      const write = (name, text) => writeFileSync(join(build, 'files', projectDir, name), text, { flag: 'a' });
      write('.env.production', '\nFROM_FILE=other\n');
      write(i % 2 ? '.env' : '.env.production', 'SECRET=of-$FROM_FILE\n');
    }
    const server = await nextRsServe(apps);
    for (const [i, value] of values.entries()) {
      const { file, secret } = JSON.parse((await get(server, `app${i}`, '/api/env')).body);
      assert.deepEqual([file, secret], [value, `of-${value}`]);
    }
  });

  test('APP-6 no app starts when another one cannot be served', { skip }, async (t) => {
    const apps = copies(t, 6);
    const runtime = join(apps[0].build, 'runtime.sh');
    writeFileSync(runtime, `#!/bin/sh\ntouch ${apps[0].build}/started\nsleep 5\n`, { mode: 0o755 });
    Object.assign(apps[0], { runtime, always_on: true });
    writeFileSync(join(apps[5].build, 'next-rs-manifest.json'), '{}');
    await assert.rejects(nextRsServe(apps), /the app app5: .*manifest/);
    await pause(300);
    assert.ok(!existsSync(join(apps[0].build, 'started')));
  });

  test('APP-1 a build without its worker stops the server at its start', { skip }, async (t) => {
    const [a, b] = copies(t, 2);
    rmSync(join(b.build, 'worker.mjs'));
    await assert.rejects(nextRsServe([a, b]), /the app app1: .*worker\.mjs/);
  });

  test('SEC-1 an app does not get the .env file of the folder where the server started', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1), { prepare: (folder) => writeFileSync(join(folder, '.env'), 'SECRET=of-the-server\n') });
    assert.equal(JSON.parse((await get(server, 'app0', '/api/env')).body).secret, null);
  });

  test('APP-1 an open answer can still ask the app itself while the server stops', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1));
    let begun;
    const started = new Promise((resolve) => (begun = resolve));
    const answer = get(server, 'app0', '/api/self', { onChunk: () => begun() });
    await started;
    const stopped = server.stop();
    assert.equal((await answer).body, 'first status 200');
    assert.equal(await stopped, 143);
  });

  test('APP-1 two apps cannot share the files of a build through a link', { skip }, async (t) => {
    const [a, b] = copies(t, 2);
    rmSync(join(b.build, 'files'), { recursive: true });
    symlinkSync(join(a.build, 'files'), join(b.build, 'files'));
    await assert.rejects(nextRsServe([a, b]), /app0 and app1 have the same/);
    // Nor through hard links, as `cp -al` makes them: a worker writes into the file.
    rmSync(b.build, { recursive: true });
    await promisify(execFile)('cp', ['-al', a.build, b.build]);
    await assert.rejects(nextRsServe([a, b]), /app0 and app1 share the file/);
    // Nor through a link inside, also when the folder is still empty.
    rmSync(b.build, { recursive: true });
    cpSync(a.build, b.build, { recursive: true, verbatimSymlinks: true });
    const { projectDir, distDir } = JSON.parse(readFileSync(join(a.build, 'next-rs-manifest.json'), 'utf8'));
    const empty = join(a.build, '../empty');
    mkdirSync(empty);
    for (const { build } of [a, b]) {
      const cache = join(build, 'files', projectDir, distDir, 'cache');
      rmSync(cache, { recursive: true, force: true });
      mkdirSync(cache);
      symlinkSync(empty, join(cache, 'fetch-cache'));
    }
    await assert.rejects(nextRsServe([a, b]), /app0 and app1 share the folder/);
    // Nor when it is not there yet: the first app that writes makes it.
    rmSync(empty, { recursive: true });
    await assert.rejects(nextRsServe([a, b]), /app0: the link .*fetch-cache leads nowhere/);
    for (const { build } of [a, b]) {
      rmSync(join(build, 'cache'), { recursive: true, force: true });
      symlinkSync(empty, join(build, 'cache'));
    }
    await assert.rejects(nextRsServe([a, b]), /app0: the link .*app0\/cache leads nowhere/);
  });

  test('APP-1 an app that writes a line without an end does not fill the memory of the server', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1));
    server.child.stdout.removeAllListeners('data').resume();
    assert.equal((await get(server, 'app0', '/api/flood', { method: 'POST' })).body, 'written');
    const peak = Number(/^VmHWM:\s+(\d+)/m.exec(readFileSync(`/proc/${server.child.pid}/status`, 'utf8'))[1]) / 1024;
    assert.ok(peak < 100, `${peak} MiB`);
  });

  test('RUN-1 a build of an earlier version still gets its worker', { skip }, async (t) => {
    const [{ build: copy }] = copies(t, 1);
    const folder = join(copy, '..');
    renameSync(copy, join(folder, '.next-rs'));
    const script = join(folder, '.next-rs/worker.mjs');
    const text = readFileSync(script, 'utf8');
    // Version 4 had the same messages, without those about `waitUntil`.
    const old = text.replace('const PROTOCOL = 5;', 'const PROTOCOL = 4;').replace(/^.*send\(\{ type: 'waitUntil\..*$/gm, '');
    assert.ok(old.includes('const PROTOCOL = 4;') && !old.includes('waitUntil.'));
    writeFileSync(script, old);
    const server = await nextRs(folder);
    assert.equal((await fetchRaw(server, '/dash')).status, 200, server.log);
  });

  test('APP-3 100 simultaneous requests wake one worker, and all succeed', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1));
    const answers = await Promise.all(Array.from({ length: 100 }, () => get(server, 'app0', '/dash')));
    assert.ok(answers.every((a) => a.status === 200));
    assert.equal((await workers(server)).length, 1);
    const [app] = (await server.status()).apps;
    assert.deepEqual([app.wakes, app.requests, app.activeRequests], [1, 100, 0]);
    assert.ok(app.lastWakeMs > 0);
  });

  test('APP-3 no more than queue_limit requests wait for a worker', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1), { defaults: { queue_limit: 5 } });
    const answers = await Promise.all(Array.from({ length: 20 }, () => get(server, 'app0', '/dash')));
    const count = (status) => answers.filter((a) => a.status === status).length;
    assert.deepEqual([count(200), count(503)], [5, 15]);
    // The limit is only for those who wait.
    const later = await Promise.all(Array.from({ length: 20 }, () => get(server, 'app0', '/dash')));
    assert.ok(later.every((a) => a.status === 200));
  });

  test('APP-4 the crashes of one app do not touch the others', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 3));
    let done = false;
    const seen = [];
    const others = ['app1', 'app2'].map(async (name) => {
      while (!done) seen.push((await get(server, name, '/dash')).status);
    });
    for (let i = 1; i <= 4; i++) {
      // It answers first and ends a moment later.
      assert.equal((await get(server, 'app0', '/api/crash', { method: 'POST' })).status, 200);
      await until(server, 'app0', (app) => app.crashes === i);
    }
    done = true;
    await Promise.all(others);
    assert.deepEqual([...new Set(seen)], [200]);
    const { apps } = await server.status();
    assert.deepEqual(apps.map((a) => a.crashes), [4, 0, 0]);
    assert.match(server.log, /\[app0\] the worker stopped: exit code 7/);
    // After the pause it works again.
    const back = await until(server, 'app0', (app) => app.state !== 'failed');
    assert.equal(back.state, 'asleep');
    assert.equal((await get(server, 'app0', '/dash')).status, 200);
  });

  test('APP-4 an app that crashes again and again gets 503 at once, for a time', { skip }, async (t) => {
    const [good, bad] = copies(t, 2);
    const server = await nextRsServe([good, { ...bad, runtime: 'false' }]);
    // One request is one try.
    assert.equal((await get(server, 'app1', '/dash')).status, 503);
    await pause(500);
    assert.equal((await server.status()).apps[1].crashes, 1);
    const deadline = Date.now() + 20_000;
    let app;
    do {
      assert.equal((await get(server, 'app1', '/dash')).status, 503);
      app = (await server.status()).apps[1];
      assert.ok(Date.now() < deadline, JSON.stringify(app));
    } while (app.state !== 'failed');
    assert.match(app.reason, /stopped before it was ready/);
    // The quickest of three: a busy machine can hold up one of them, but a wait would be in all.
    const times = [];
    for (let i = 0; i < 3; i++) {
      const began = Date.now();
      assert.equal((await get(server, 'app1', '/dash')).status, 503);
      times.push(Date.now() - began);
    }
    assert.ok(Math.min(...times) < 500, `${times} ms`);
    // Its files need no worker.
    assert.equal((await get(server, 'app1', '/hi.txt')).status, 200);
    assert.equal((await get(server, 'app0', '/dash')).status, 200);
  });

  test('APP-6 an app that is always on starts with the server, stays, and comes back', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1, () => ({ always_on: true })), { defaults: { idle_timeout: '200ms' } });
    const { pid } = await until(server, 'app0', (app) => app.state === 'ready');
    await pause(1000);
    assert.equal((await server.status()).apps[0].pid, pid);
    await get(server, 'app0', '/api/crash', { method: 'POST' });
    const again = await until(server, 'app0', (app) => app.state === 'ready' && app.pid !== pid);
    assert.equal(again.crashes, 1);
  });

  test('OBS-1 the status shows state, memory, CPU, requests and wake time of each app', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 2));
    for (const path of ['/hi.txt', '/dash', '/dash']) await get(server, 'app0', path);
    const status = await server.status();
    assert.equal(status.pid, server.child.pid);
    assert.ok(status.memoryBytes > 1e6);
    const [a, b] = status.apps;
    const [pid] = await workers(server);
    assert.deepEqual([a.name, a.state, a.pid, a.hosts, a.requests, a.workerRequests], ['app0', 'ready', pid, ['app0.test'], 3, 2]);
    assert.ok(a.cpuSeconds > 0.05 && a.memoryBytes > 10e6 && a.lastWakeMs > 10, JSON.stringify(a));
    const none = { name: 'app1', state: 'asleep', reason: null, hosts: ['app1.test'], pid: null, memoryBytes: 0, cpuSeconds: 0, requests: 0, workerRequests: 0, activeRequests: 0, wakes: 0, crashes: 0, lastWakeMs: null };
    assert.deepEqual(b, none);
    // And for people.
    const { stdout } = await promisify(execFile)(binary, ['status', '-c', join(server.folder, 'next-rs.toml')]);
    assert.match(stdout, /^app0 +ready .*\napp1 +asleep /m);
  });

  test('OBS-1 the CPU time of a worker that crashed counts, also when nobody asked before', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1));
    await get(server, 'app0', '/dash');
    // The server looks every 2 seconds.
    await pause(3000);
    await get(server, 'app0', '/api/crash', { method: 'POST' });
    const app = await until(server, 'app0', ({ crashes, pid }) => crashes === 1 && pid === null);
    assert.ok(app.cpuSeconds > 0.05, JSON.stringify(app));
  });

  test('OBS-1 the CPU time of a worker that crashed before it was ready counts too', { skip }, async (t) => {
    const [app] = copies(t, 1);
    const runtime = join(app.build, 'runtime.sh');
    writeFileSync(runtime, `#!/bin/sh\nexec '${process.execPath}' -e 'for (const end = Date.now() + 4000; Date.now() < end;); process.exit(1)'\n`, { mode: 0o755 });
    const server = await nextRsServe([{ ...app, runtime }]);
    assert.equal((await get(server, 'app0', '/dash')).status, 503);
    const { cpuSeconds, crashes } = await until(server, 'app0', (status) => status.crashes > 0);
    assert.ok(cpuSeconds > 0.05, `${cpuSeconds} s, ${crashes} crashes`);
  });

  test('SEC-5 only the user of the server can use the admin socket, and a second server does not take it', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 1));
    const socket = join(server.folder, 'admin.sock');
    assert.equal(statSync(socket).mode & 0o777, 0o600);
    const config = readFileSync(join(server.folder, 'next-rs.toml'), 'utf8');
    // At a port of its own, so that only the socket is in the way.
    const other = join(server.folder, 'other.toml');
    writeFileSync(other, config.replace(/^listen = .*$/m, 'listen = "127.0.0.1:0"'));
    const start = () => promisify(execFile)(binary, ['serve', '-c', other], { timeout: 3000 }).catch((e) => e);
    const second = await start();
    assert.equal(second.code, 1);
    assert.match(second.stderr, /admin\.sock: another server uses it/);
    assert.equal((await server.status()).apps.length, 1);
    await server.stop();
    // Two that start at the same time: one gets the socket.
    const codes = (await Promise.all(Array.from({ length: 6 }, start))).map((e) => e.code).sort();
    assert.deepEqual(codes, [1, 1, 1, 1, 1, 143]);
    assert.throws(() => statSync(socket), { code: 'ENOENT' });
    const none = await promisify(execFile)(binary, ['status', '--json', '-c', join(server.folder, 'next-rs.toml')]).catch((e) => e);
    assert.equal(none.code, 1);
    assert.match(none.stderr, /admin\.sock/);
  });

  test('APP-1 a stop ends the workers of all apps after their open requests', { skip }, async (t) => {
    const server = await nextRsServe(copies(t, 3));
    let begun = 0;
    let all;
    const started = new Promise((resolve) => (all = resolve));
    const onChunk = () => ++begun >= 3 && all();
    const slow = ['app0', 'app1', 'app2'].map((name) => get(server, name, '/slow', { onChunk }));
    await started;
    const pids = await workers(server);
    assert.equal(await server.stop(), 143);
    assert.deepEqual((await Promise.all(slow)).map((a) => a.status), [200, 200, 200]);
    assert.equal(pids.length, 3);
    for (const pid of pids) assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
  });
});
