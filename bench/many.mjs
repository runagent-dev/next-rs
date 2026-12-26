#!/usr/bin/env node
// Compares 20 apps on one `next-rs serve` with 20 times `next start` (PERF-1, PERF-2, PERF-7).
// usage: node bench/many.mjs run [--runs 5] [--copies 4] [--out <file.json>]
//        node bench/many.mjs report <file.json>    the tables of an earlier run, as Markdown
//        node bench/many.mjs help                  this text
// Four copies of each app of bench/apps. Every app gets some requests; then two of them, a blog and a
// dashboard, have 15 requests per second each and nobody uses the others. All servers have CPUs 0 and 1,
// as on a small VPS, and the load comes from the other CPUs of the same machine. Memory is the sum of PSS.
import { execFile, spawn } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { cpus, loadavg, release, totalmem } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs, promisify } from 'node:util';
import { names, toTable, verdict } from './lib/many.mjs';
import { family, pss } from './lib/processes.mjs';
import { cpuList, median, order, percentile } from './lib/stats.mjs';

const exec = promisify(execFile);
const self = fileURLToPath(import.meta.url);
const root = join(dirname(self), '..');
const { positionals: [command, file], values: options } = parseArgs({
  allowPositionals: true,
  options: { runs: { type: 'string', default: '5' }, copies: { type: 'string', default: '4' }, out: { type: 'string' } },
});
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const PORT = 4900;
const SERVER_CPUS = '0,1';
const taken = new Set(SERVER_CPUS.split(',').flatMap((n) => cpuList(readFileSync(`/sys/devices/system/cpu/cpu${n}/topology/thread_siblings_list`, 'utf8'))));
const LOAD_CPUS = cpus().map((_, i) => i).filter((i) => !taken.has(i));
const RATE = 15;
const ACTIVE = ['blog-1', 'dashboard-1'];
/** Longer than any pause between two requests of an active app. */
const IDLE = '2s';

const oracle = join(root, 'compat/oracle');
const next = join(oracle, 'node_modules/next/dist/bin/next');
const binary = join(root, 'target/release/next-rs');
const kinds = readdirSync(join(root, 'bench/apps'));
const routes = Object.fromEntries(kinds.map((kind) => [kind, JSON.parse(readFileSync(join(root, 'bench/apps', kind, 'bench.json'), 'utf8'))]));
const kindOf = (app) => app.replace(/-\d+$/, '');
const env = { ...process.env, NODE_ENV: 'production', NEXT_TELEMETRY_DISABLED: '1' };

/** Whether systemd can give the servers of one case a cgroup, for the memory as the kernel counts it. */
const scopes = await exec('systemd-run', ['--user', '--scope', '--quiet', 'true']).then(() => true, () => false);
let slice;
/** The memory of that cgroup in MiB, with its share of the file cache. */
function cgroup(server) {
  if (!scopes) return undefined;
  const own = readFileSync(`/proc/${server.pid}/cgroup`, 'utf8').trim().split('::')[1];
  if (!own.includes(slice)) throw new Error(`${own} is not in ${slice}`);
  return Number(readFileSync(`/sys/fs/cgroup${dirname(own)}/memory.current`, 'utf8')) / 2 ** 20;
}

/** Milliseconds until the first byte of the answer. */
const firstByte = (port, app, path) => new Promise((resolve, reject) => {
  const began = performance.now();
  const req = request({ host: '127.0.0.1', port, path, agent: false, headers: { host: `${app}.test` } }, (res) => {
    const time = performance.now() - began;
    res.resume().once('end', () => (res.statusCode === 200 ? resolve(time) : reject(new Error(`${app}${path} gives ${res.statusCode}`))));
  });
  req.once('error', reject).end();
});

/** Some requests for each app, as after its first visitors. */
async function visit(apps, portOf) {
  for (const app of apps) for (const path of routes[kindOf(app)].mix) await firstByte(portOf(app), app, path);
}

/** Requests for the two active apps. Gives the memory meanwhile, and how the requests went. */
async function busy(servers, portOf) {
  const [samples, kernel] = [[], []];
  // Their wakes are measured apart.
  for (const app of ACTIVE) await firstByte(portOf(app), app, routes[kindOf(app)].mix[0]);
  const orders = (app) => JSON.stringify({ port: portOf(app), host: `${app}.test`, paths: routes[kindOf(app)].mix, users: 5, seconds: 6, rate: RATE });
  const loads = ACTIVE.map((app) => exec('taskset', ['-c', LOAD_CPUS.join(), process.execPath, join(root, 'bench/load.mjs'), orders(app)], { maxBuffer: 1 << 28 }));
  await pause(3000);
  for (let i = 0; i < 5; i++) {
    samples.push(servers.reduce((sum, server) => sum + pss(server.pid), 0));
    kernel.push(cgroup(servers[0]));
    await pause(400);
  }
  const answers = (await Promise.all(loads)).map(({ stdout }) => JSON.parse(stdout));
  return { memory: median(samples), cgroup: scopes ? median(kernel) : undefined, p95: percentile(answers.flatMap((a) => a.latencies), 95), errors: answers.reduce((n, a) => n + a.errors, 0) };
}

/** Starts a server on the CPUs for servers. `stop` waits for its end. */
function start(argv, cwd) {
  const [program, ...args] = [...(scopes ? ['systemd-run', '--user', '--scope', '--quiet', `--slice=${slice}`] : []), 'taskset', '-c', SERVER_CPUS, ...argv];
  const child = spawn(program, args, { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] });
  const server = { pid: child.pid, log: '' };
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (d) => (server.log += d));
  const exited = new Promise((resolve) => child.once('exit', resolve));
  server.ready = async () => {
    for (const end = Date.now() + 90_000; !/ready/i.test(server.log); await pause(10)) {
      if (child.exitCode !== null || Date.now() > end) throw new Error(`${argv.join(' ')} did not start:\n${server.log}`);
    }
  };
  server.stop = async () => {
    child.kill('SIGTERM');
    const late = setTimeout(() => child.kill('SIGKILL'), 20_000);
    await exited;
    clearTimeout(late);
  };
  return server;
}

const SYSTEMS = {
  async 'next start'(apps, dirs) {
    const portOf = (app) => PORT + apps.indexOf(app);
    const servers = apps.map((app) => start([process.execPath, next, 'start', '-H', '127.0.0.1', '-p', String(portOf(app))], dirs[app]));
    try {
      await Promise.all(servers.map((server) => server.ready()));
      const fresh = await busy(servers, portOf);
      await visit(apps, portOf);
      const after = await busy(servers, portOf);
      return { activeFresh: fresh.memory, active: after.memory, activeCgroup: after.cgroup, p95: after.p95, errors: fresh.errors + after.errors };
    } finally {
      await Promise.all(servers.map((server) => server.stop()));
    }
  },
  async 'next-rs'(apps, dirs, folder) {
    const config = [
      `[server]\nlisten = "127.0.0.1:${PORT}"\nadmin_socket = "admin.sock"\n\n[defaults]\nidle_timeout = "${IDLE}"\n`,
      ...apps.map((app) => `[[apps]]\nname = "${app}"\nbuild = "${join(dirs[app], '.next-rs')}"\nhosts = ["${app}.test"]\n`),
    ];
    writeFileSync(join(folder, 'next-rs.toml'), config.join('\n'));
    const server = start([binary, 'serve', '-c', join(folder, 'next-rs.toml')], folder);
    const portOf = () => PORT;
    const allAsleep = async () => {
      for (const end = Date.now() + 30_000; family(server.pid).length > 1; await pause(50)) if (Date.now() > end) throw new Error(`some app does not sleep:\n${server.log}`);
    };
    try {
      await server.ready();
      const unused = pss(server.pid);
      await visit(apps, portOf);
      await allAsleep();
      const [asleep, asleepCgroup] = [pss(server.pid), cgroup(server)];
      const after = await busy([server], portOf);
      await allAsleep();
      const wakes = [];
      for (const app of apps) {
        const { dynamic } = routes[kindOf(app)];
        if (dynamic) wakes.push(await firstByte(PORT, app, dynamic));
      }
      return { unused, asleep, asleepCgroup, active: after.memory, activeCgroup: after.cgroup, p95: after.p95, errors: after.errors, wakes };
    } finally {
      await server.stop();
    }
  },
};

function report({ about, results }) {
  const of = (system, measure) => median(results.filter((r) => r.system === system).map((r) => r[measure]));
  const loads = results.map((r) => r.load);
  return [
    toTable(verdict(results)),
    '',
    `- Date: ${about.date}. Commit: \`${about.commit}\`. Next.js ${about.next}, Node ${about.node}.`,
    `- Machine: ${about.cpu}, Linux ${about.kernel}, ${about.memory} GiB. The servers had CPUs ${SERVER_CPUS}; the load came from other cores of the **same** machine. Load average before each case: ${Math.min(...loads).toFixed(1)} to ${Math.max(...loads).toFixed(1)}, which includes the case before.`,
    `- ${about.apps} apps: ${kinds.length} kinds, ${about.apps / kinds.length} copies of each. ${ACTIVE.join(' and ')} had ${RATE} requests per second each. ${about.runs} runs, in turns; medians, with the range in parentheses.`,
    `- next-rs had its default settings, except idle_timeout = "${IDLE}" to keep the test short (default 10 minutes).`,
    `- p95 latency of the active apps: next start ${of('next start', 'p95').toFixed(0)} ms, next-rs ${of('next-rs', 'p95').toFixed(0)} ms.`,
    `- As the cgroup counts it, with file cache: ${results.some((r) => r.activeCgroup) ? `next start ${of('next start', 'activeCgroup').toFixed(0)} MiB, next-rs ${of('next-rs', 'activeCgroup').toFixed(0)} MiB with 2 active apps and ${of('next-rs', 'asleepCgroup').toFixed(0)} MiB asleep` : 'not measured'}.`,
    `- The next-rs server before any request: ${of('next-rs', 'unused').toFixed(0)} MiB.`,
    `- Failed requests: ${results.reduce((n, r) => n + r.errors, 0)}.`,
  ].join('\n');
}

if (command === 'report' && file) {
  console.log(report(JSON.parse(readFileSync(file, 'utf8'))));
} else if (command === 'run') {
  // This process also sends requests: those that wake an app.
  await exec('taskset', ['-a', '-cp', LOAD_CPUS.join(), String(process.pid)]);
  await exec('cargo', ['build', '--release', '--locked', '-p', 'next-rs-cli'], { cwd: root });
  const apps = names(kinds, Number(options.copies));
  const folder = join(oracle, '.work-bench-many');
  rmSync(folder, { recursive: true, force: true });
  const dirs = Object.fromEntries(apps.map((app) => [app, join(folder, app)]));
  const results = [];
  const runs = Number(options.runs);
  try {
    await Promise.all(kinds.map(async (kind) => {
      const first = dirs[`${kind}-1`];
      cpSync(join(root, 'bench/apps', kind), first, { recursive: true });
      await exec(binary, ['build', first], { maxBuffer: 1 << 28 });
      for (const app of apps) if (kindOf(app) === kind && !existsSync(dirs[app])) cpSync(first, dirs[app], { recursive: true, verbatimSymlinks: true, preserveTimestamps: true });
    }));
    for (let run = 0; run < runs; run++) {
      for (const system of order(Object.keys(SYSTEMS), run)) {
        const load = loadavg()[0];
        slice = `nextrsbench${process.pid}n${results.length}.slice`;
        const measured = await SYSTEMS[system](apps, dirs, folder).finally(() => scopes && exec('systemctl', ['--user', 'stop', slice]));
        const result = { run, system, load, ...measured };
        results.push(result);
        console.error(`${run + 1}/${runs} ${system}: ${Math.round(result.active)} MiB active${result.asleep ? `, ${result.asleep.toFixed(1)} MiB asleep, p95 wake ${Math.round(percentile(result.wakes, 95))} ms` : ''}, ${result.errors} errors`);
      }
    }
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
  const about = {
    date: new Date().toISOString(),
    commit: (await exec('git', ['describe', '--always', '--dirty'], { cwd: root })).stdout.trim(),
    next: JSON.parse(readFileSync(join(oracle, 'node_modules/next/package.json'), 'utf8')).version,
    node: process.version,
    cpu: cpus()[0].model,
    kernel: release(),
    memory: Math.round(totalmem() / 2 ** 30),
    apps: apps.length,
    runs,
  };
  const out = options.out ?? join(root, 'target/bench', `many-${about.date.replace(/[:.]/g, '-')}.json`);
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, `${JSON.stringify({ about, results }, null, 1)}\n`);
  console.log(report({ about, results }));
  console.error(`raw results: ${out}`);
} else {
  console.log(readFileSync(self, 'utf8').split('\n').slice(1, 9).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(['help', undefined].includes(command) ? 0 : 2);
}
