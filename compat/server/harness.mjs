// Builds a fixture and serves it with `next start` and with `next-rs start`.
import { execFile, spawn } from 'node:child_process';
import { lookup } from 'node:dns/promises';
import { cpSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { request as httpRequest } from 'node:http';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

export const root = fileURLToPath(new URL('../..', import.meta.url));
const oracle = join(root, 'compat/oracle');
const next = join(oracle, 'node_modules/next/dist/bin/next');
export const binary = process.env.NEXT_RS_BIN ?? join(root, 'target/debug/next-rs');
/** The runtime of the worker, for the same tests on Bun. `next start` always runs on Node: it is the reference. */
export const runtime = process.env.NEXT_RS_RUNTIME ?? 'node';
export const isBun = /^bun/.test(basename(runtime));
export const skip = !existsSync(next) && 'the oracle is not installed (scripts/setup.sh)';

const cleanups = [];
export async function cleanup() {
  for (const f of cleanups.splice(0).reverse()) await f();
}

const env = { ...process.env, NEXT_TELEMETRY_DISABLED: '1' };

/**
 * A build of a copy of `fixture`, for both servers. The copy lives in the oracle, for its `next`.
 * `prepare` can add files to it.
 */
export async function build(fixture, { prepare, env: more = {} } = {}) {
  if (!existsSync(binary)) throw new Error(`${binary} is missing. Run: cargo build -p next-rs-cli`);
  const dir = mkdtempSync(join(oracle, '.work-'));
  cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
  cpSync(join(root, fixture), dir, { recursive: true, verbatimSymlinks: true });
  await prepare?.(dir);
  await promisify(execFile)(binary, ['build', dir], { env: { ...env, ...more } });
  return dir;
}

export async function freePort() {
  const server = createServer().listen(0, '127.0.0.1');
  await new Promise((resolve) => server.once('listening', resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return port;
}

/** Starts a server and waits until it listens. */
async function start(command, args, options, port) {
  const child = spawn(command, args, { stdio: ['ignore', 'pipe', 'pipe'], ...options });
  const server = { child, port, log: '' };
  child.stdout.on('data', (d) => (server.log += d));
  child.stderr.on('data', (d) => (server.log += d));
  server.exited = new Promise((resolve) => child.once('exit', (code, signal) => resolve(code ?? signal)));
  // After the exit, when the whole log is there too.
  server.closed = new Promise((resolve) => child.once('close', resolve));
  server.stop = async (signal = 'SIGTERM') => {
    child.kill(signal);
    return server.exited;
  };
  cleanups.push(() => server.stop('SIGKILL'));
  const deadline = Date.now() + 30_000;
  // Not the end of "Address already in use".
  while (!/\bready\b/i.test(server.log)) {
    if (child.exitCode !== null) await server.closed;
    if (child.exitCode !== null || Date.now() > deadline) throw new Error(`${command} did not start:\n${server.log}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  // With port 0 the system chooses one that is free, also when many tests start servers at once.
  if (port === 0) server.port = Number(/ready on http:\/\/\S+:(\d+)/.exec(server.log)[1]);
  return server;
}

/** How many milliseconds a process and its children had a core: `utime` and `stime` in proc_pid_stat(5). */
export function cpuTime(pid) {
  const fields = readFileSync(`/proc/${pid}/stat`, 'utf8').replace(/^.*\) /s, '').split(' ');
  const children = readdirSync(`/proc/${pid}/task`).flatMap((id) => readFileSync(`/proc/${pid}/task/${id}/children`, 'utf8').split(' ').filter(Boolean));
  return children.reduce((sum, child) => sum + cpuTime(child), (Number(fields[11]) + Number(fields[12])) * 10);
}

/** Where both servers listen. For `localhost` that is ::1 on some computers. */
const firstAddress = async (hostname) => (await lookup(hostname, { order: 'verbatim' })).address;

export async function nextStart(dir, { env: more = {}, hostname = '127.0.0.1' } = {}) {
  // Next.js does not say which port it got for 0. Another test can take a free one before it does.
  for (let tries = 1; ; tries++) {
    const port = await freePort();
    try {
      const server = await start(process.execPath, ['--dns-result-order=verbatim', next, 'start', '-H', hostname, '-p', String(port)], { cwd: dir, env: { ...env, ...more } }, port);
      return Object.assign(server, { host: await firstAddress(hostname) });
    } catch (error) {
      if (tries === 5 || !/EADDRINUSE/.test(error.message)) throw error;
    }
  }
}

/** `files` is the limit of open files that the server starts with. */
export async function nextRs(dir, { args = [], env: more = {}, files, hostname = '127.0.0.1' } = {}) {
  const command = [binary, 'start', join(dir, '.next-rs'), '-H', hostname, '-p', '0', '--runtime', runtime, ...args];
  if (files) command.unshift('sh', '-c', `ulimit -Sn ${files}; exec "$@"`, 'sh');
  const server = await start(command[0], command.slice(1), { cwd: root, env: { ...env, ...more } }, 0);
  return Object.assign(server, { host: await firstAddress(hostname) });
}

/** The text of a `next-rs.toml`: every value here is a text, a list, a number or a boolean, which JSON writes as TOML does. */
const toToml = (table) => Object.entries(table).map(([key, value]) => `${key} = ${JSON.stringify(value)}\n`).join('');

/**
 * `next-rs serve` for many apps. Each app has `name`, `build` and `hosts`, and `env` as an object for its `env_file`.
 * `server.folder` has the config and the admin socket.
 */
export async function nextRsServe(apps, { defaults = {}, cache, env: more = {}, prepare } = {}) {
  const folder = mkdtempSync(join(tmpdir(), 'next-rs-serve-'));
  cleanups.push(() => rmSync(folder, { recursive: true, force: true }));
  const tables = apps.map(({ env: own, ...app }) => {
    if (!own) return app;
    writeFileSync(join(folder, `${app.name}.env`), Object.entries(own).map(([name, value]) => `${name}=${value}\n`).join(''));
    return { ...app, env_file: `${app.name}.env` };
  });
  const config = [
    `[server]\n${toToml({ listen: '127.0.0.1:0', admin_socket: 'admin.sock' })}`,
    `[defaults]\n${toToml({ runtime, ...defaults })}`,
    ...(cache ? [`[cache]\n${toToml(cache)}`] : []),
    ...tables.map((app) => `[[apps]]\n${toToml(app)}`),
  ];
  writeFileSync(join(folder, 'next-rs.toml'), config.join('\n'));
  // It can add files to the folder where the server starts.
  await prepare?.(folder);
  const server = await start(binary, ['serve', '-c', join(folder, 'next-rs.toml')], { cwd: folder, env: { ...env, ...more } }, 0);
  /** What `next-rs status --json` says. */
  server.status = async () => {
    const { stdout } = await promisify(execFile)(binary, ['status', '--json', '-c', join(folder, 'next-rs.toml')]);
    return JSON.parse(stdout);
  };
  return Object.assign(server, { folder });
}

/** Far more than any answer needs. A request without an answer then fails its own test, by name. */
const MAX_WAIT = 120_000;

/** One request, with the path exactly as given. Resolves with the whole response. */
export function fetchRaw(server, path, { method = 'GET', headers = {}, body, onChunk, signal, localAddress } = {}) {
  return new Promise((resolve, reject) => {
    const req = httpRequest({ host: server.host ?? '127.0.0.1', port: server.port, path, method, agent: false, signal, localAddress, headers: { host: 'app.test', ...headers } });
    const limit = setTimeout(() => req.destroy(new Error(`${method} ${path}: no whole answer in ${MAX_WAIT} ms\n${server.log?.slice(-2000)}`)), MAX_WAIT);
    req.once('close', () => clearTimeout(limit));
    req.once('error', reject);
    req.once('response', (res) => {
      const chunks = [];
      res.on('data', (chunk) => {
        chunks.push(chunk);
        onChunk?.(chunk.toString());
      });
      res.once('error', reject);
      res.once('end', () => resolve({ status: res.statusCode, headers: res.headersDistinct, raw: Buffer.concat(chunks), body: Buffer.concat(chunks).toString() }));
    });
    req.end(body);
  });
}

/** The processes that run the worker script of this build. */
export async function workers(server) {
  const { stdout } = await promisify(execFile)('ps', ['-o', 'pid=', '--ppid', String(server.child.pid)]).catch((e) => e);
  return stdout.trim().split(/\s+/).filter(Boolean).map(Number);
}
