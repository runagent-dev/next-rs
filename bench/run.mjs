#!/usr/bin/env node
// Compares next-rs with `next start` on the benchmark apps (PRD, "Benchmark method").
// usage: node bench/run.mjs run [--apps a,b] [--runs 5] [--seconds 5] [--bun] [--out <file.json>]
//        --bun compares the runtimes instead of the memory profiles: both servers, on Node and on Bun
//        node bench/run.mjs report <file.json>     the tables of an earlier run, as Markdown
//        node bench/run.mjs help                   this text
// The servers get CPUs 0 and 1, as on a small VPS. The load comes from the other CPUs of the same
// machine, which the PRD wants on a machine of its own: the report says so. Run it on a machine that
// does nothing else. Memory is the sum of PSS over all processes of the server.
import { execFile, spawn } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, loadavg, release, totalmem } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs, promisify } from 'node:util';
import { cpuList, median, order, percentile, table } from './lib/stats.mjs';

const exec = promisify(execFile);
const self = fileURLToPath(import.meta.url);
const root = join(dirname(self), '..');
const { positionals: [command, file], values: options } = parseArgs({
  allowPositionals: true,
  options: { apps: { type: 'string' }, runs: { type: 'string', default: '5' }, seconds: { type: 'string', default: '5' }, out: { type: 'string' }, bun: { type: 'boolean' } },
});
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const PORT = 4870;
const SERVER_CPUS = '0,1';
// Two threads of one core share it, so the load also stays off the other threads of the server's cores.
const taken = new Set(SERVER_CPUS.split(',').flatMap((n) => cpuList(readFileSync(`/sys/devices/system/cpu/cpu${n}/topology/thread_siblings_list`, 'utf8'))));
const LOAD_CPUS = cpus().map((_, i) => i).filter((i) => !taken.has(i));
const USERS = [20, 100, 200];
const GENERATORS = Math.min(6, Math.max(1, LOAD_CPUS.length));
/** Requests per second for the latency: about a third of what the slowest case can do. */
const RATE = 30;

const oracle = join(root, 'compat/oracle');
const next = join(oracle, 'node_modules/next/dist/bin/next');
const binary = join(root, 'target/release/next-rs');
const rs = (...args) => (dir) => ({ cwd: dir, argv: [binary, 'start', '.next-rs', '-H', '127.0.0.1', '-p', String(PORT), ...args] });
const nextStart = (runtime) => (dir) => ({ cwd: dir, argv: [runtime, next, 'start', '-H', '127.0.0.1', '-p', String(PORT)] });
const bun = join(root, 'compat/bun/node_modules/.bin/bun');
const SYSTEMS = {
  'next start': nextStart(process.execPath),
  'next-rs performance': rs(),
  ...(options.bun
    ? { 'next start on Bun': nextStart(bun), 'next-rs on Bun': rs('--runtime', bun) }
    : { 'next-rs balanced': rs('--memory-profile', 'balanced'), 'next-rs compact': rs('--memory-profile', 'compact') }),
};

/** The server process and everything that it started. */
function family(pid) {
  const parents = new Map();
  for (const name of readdirSync('/proc').filter((n) => /^\d+$/.test(n))) {
    try {
      const parent = Number(readFileSync(`/proc/${name}/stat`, 'utf8').replace(/^.*\) /, '').split(' ')[1]);
      parents.set(Number(name), parent);
    } catch {} // It ended meanwhile.
  }
  const all = [pid];
  for (const one of all) for (const [child, parent] of parents) if (parent === one) all.push(child);
  return all;
}

const pss = (pid) => family(pid).reduce((sum, p) => sum + Number(/^Pss:\s+(\d+)/m.exec(readFileSync(`/proc/${p}/smaps_rollup`, 'utf8'))[1]) / 1024, 0);
/** CPU time in milliseconds. The kernel counts it in ticks of 10 ms. */
const cpu = (pid) => family(pid).reduce((sum, p) => {
  const fields = readFileSync(`/proc/${p}/stat`, 'utf8').replace(/^.*\) /, '').split(' ');
  return sum + (Number(fields[11]) + Number(fields[12])) * 10;
}, 0);

let scopeCount = 0;
/** The memory that the kernel counts for the server, with its share of the file cache, in MiB. */
function cgroup(pid) {
  if (!scopes) return undefined;
  const path = readFileSync(`/proc/${pid}/cgroup`, 'utf8').trim().split('::')[1];
  return Number(readFileSync(`/sys/fs/cgroup${path}/memory.current`, 'utf8')) / 2 ** 20;
}
/** Whether systemd can give each server a cgroup of its own. */
const scopes = await exec('systemd-run', ['--user', '--scope', '--quiet', 'true']).then(() => true, () => false);

async function load(orders, processes = 1) {
  const parts = await Promise.all(Array.from({ length: processes }, async () => {
    const own = { ...orders, port: PORT, users: Math.ceil(orders.users / processes) };
    const { stdout } = await exec('taskset', ['-c', LOAD_CPUS.join(), process.execPath, join(root, 'bench/load.mjs'), JSON.stringify(own)], { maxBuffer: 1 << 30 });
    return JSON.parse(stdout);
  }));
  return { latencies: parts.flatMap((p) => p.latencies), inTime: parts.reduce((n, p) => n + p.inTime, 0), errors: parts.reduce((n, p) => n + p.errors, 0) };
}

async function measure(app, dir, system, seconds) {
  const { mix, dynamic } = JSON.parse(readFileSync(join(root, 'bench/apps', app, 'bench.json'), 'utf8'));
  const { cwd, argv } = SYSTEMS[system](dir);
  const scope = `next-rs-bench-${process.pid}-${scopeCount++}`;
  const command = [...(scopes ? ['systemd-run', '--user', '--scope', '--quiet', `--unit=${scope}`] : []), 'taskset', '-c', SERVER_CPUS, ...argv];
  const child = spawn(command[0], command.slice(1), { cwd, stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, NODE_ENV: 'production', NEXT_TELEMETRY_DISABLED: '1' } });
  // Not the start of the scope, which takes some time of its own.
  while (scopes && child.exitCode === null && !readFileSync(`/proc/${child.pid}/cgroup`, 'utf8').includes(`${scope}.scope`)) await pause(1);
  const began = Date.now();
  let log = '';
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (d) => (log += d));
  const exited = new Promise((resolve) => child.once('exit', resolve));
  const result = { app, system, load: loadavg()[0] };
  try {
    while (!/ready/i.test(log)) {
      if (child.exitCode !== null || Date.now() - began > 30_000) throw new Error(`${system} did not start:\n${log}`);
      await pause(5);
    }
    result.readyMs = Date.now() - began;
    const first = Date.now();
    const answer = await fetch(`http://127.0.0.1:${PORT}${dynamic ?? mix[0]}`);
    await answer.text();
    if (!answer.ok) throw new Error(`${system}: ${dynamic ?? mix[0]} gives ${answer.status}`);
    result.firstMs = Date.now() - first;
    let errors = 0;
    // The JIT compiler needs some time to get to its final speed.
    errors += (await load({ paths: mix, users: 20, seconds: 3 })).errors;
    if (dynamic) {
      const { latencies, errors: failed } = await load({ paths: [dynamic], users: 20, seconds: 5, rate: RATE });
      errors += failed;
      result.p50 = percentile(latencies, 50);
      result.p95 = percentile(latencies, 95);
    }
    const samples = { pss: [], cgroup: [] };
    for (const users of USERS) {
      const before = cpu(child.pid);
      const sampler = setInterval(() => {
        try {
          samples.pss.push(pss(child.pid));
          samples.cgroup.push(cgroup(child.pid));
        } catch {} // A process ended meanwhile.
      }, 500);
      const { latencies, inTime, errors: failed } = await load({ paths: mix, users, seconds }, GENERATORS).finally(() => clearInterval(sampler));
      errors += failed;
      result[`rps${users}`] = inTime / seconds;
      result[`p95at${users}`] = percentile(latencies, 95);
      result[`cpu${users}`] = (cpu(child.pid) - before) / latencies.length;
    }
    if (samples.pss.length === 0) throw new Error(`${system}: no memory sample under load`);
    result.pssActive = median(samples.pss);
    result.pssPeak = Math.max(...samples.pss);
    result.cgroupActive = scopes ? median(samples.cgroup) : undefined;
    await pause(5000);
    result.pssAfter = pss(child.pid);
    result.cgroupAfter = cgroup(child.pid);
    result.errors = errors;
  } finally {
    child.kill('SIGTERM');
    const late = setTimeout(() => child.kill('SIGKILL'), 35_000);
    await exited;
    clearTimeout(late);
  }
  return result;
}

function report({ about, results }) {
  const part = (title, measure, format) => `### ${title}\n\n${table(results, measure, format)}\n`;
  const failed = results.filter((r) => r.errors > 0);
  return [
    `- Date: ${about.date}. Commit: \`${about.commit}\`. Next.js ${about.next}, Node ${about.node}${about.bun ? `, Bun ${about.bun}` : ''}.`,
    `- Machine: ${about.cpu}, Linux ${about.kernel}, ${about.memory} GiB. The server had CPUs ${SERVER_CPUS}; the load came from other cores of the **same** machine. Other work on it before each case: load average ${Math.min(...results.map((r) => r.load)).toFixed(1)} to ${Math.max(...results.map((r) => r.load)).toFixed(1)}, which includes the case before.`,
    `- ${about.runs} runs for each case, in turns, ${about.seconds} s for each load. Cells show the median, the range, and the median as a share of \`next start\`.`,
    `- Failed requests: ${failed.length === 0 ? 'none' : failed.map((r) => `${r.app} on ${r.system}: ${r.errors}`).join('; ')}.`,
    '',
    part('Memory while busy (PERF-3), MiB of PSS, the median of samples each 0.5 s under load', 'pssActive'),
    part('The highest of these samples, MiB of PSS', 'pssPeak'),
    part('Memory 5 s after the load (PERF-9), MiB of PSS', 'pssAfter'),
    part('Memory while busy as the cgroup counts it, with file cache, MiB', 'cgroupActive'),
    part('Memory 5 s after the load as the cgroup counts it, MiB', 'cgroupAfter'),
    part(`p95 latency of a dynamic route at ${RATE} requests/s (PERF-6), ms`, 'p95', { digits: 2 }),
    part(`Median latency of a dynamic route at ${RATE} requests/s, ms`, 'p50', { digits: 2 }),
    ...USERS.flatMap((users) => [
      part(`Requests per second with ${users} users`, `rps${users}`),
      part(`CPU per request with ${users} users, ms`, `cpu${users}`, { digits: 2 }),
    ]),
    part('Time until the server is ready, ms', 'readyMs'),
    part('Time of the first request after that, which wakes the worker of next-rs, ms', 'firstMs'),
  ].join('\n');
}

if (command === 'report' && file) {
  console.log(report(JSON.parse(readFileSync(file, 'utf8'))));
} else if (command === 'run') {
  await exec('cargo', ['build', '--release', '--locked', '-p', 'next-rs-cli'], { cwd: root });
  const apps = options.apps?.split(',') ?? readdirSync(join(root, 'bench/apps'));
  const [runs, seconds] = [Number(options.runs), Number(options.seconds)];
  const dirs = {};
  const results = [];
  try {
    await Promise.all(apps.map(async (app) => {
      const dir = join(oracle, `.work-bench-${app}`);
      dirs[app] = dir;
      rmSync(dir, { recursive: true, force: true });
      cpSync(join(root, 'bench/apps', app), dir, { recursive: true });
      await exec(binary, ['build', dir], { maxBuffer: 1 << 28 });
    }));
    for (let run = 0; run < runs; run++) {
      for (const app of apps) {
        for (const system of order(Object.keys(SYSTEMS), run)) {
          const result = await measure(app, dirs[app], system, seconds);
          results.push({ run, ...result });
          console.error(`${run + 1}/${runs} ${app}, ${system}: ${Math.round(result.pssActive)} MiB, ${Math.round(result.rps20)} requests/s, p95 ${result.p95 ?? '–'} ms, ${result.errors} errors`);
        }
      }
    }
  } finally {
    for (const dir of Object.values(dirs)) rmSync(dir, { recursive: true, force: true });
  }
  const about = {
    date: new Date().toISOString(),
    commit: (await exec('git', ['describe', '--always', '--dirty'], { cwd: root })).stdout.trim(),
    next: JSON.parse(readFileSync(join(oracle, 'node_modules/next/package.json'), 'utf8')).version,
    node: process.version,
    bun: options.bun && JSON.parse(readFileSync(join(root, 'compat/bun/package.json'), 'utf8')).dependencies.bun,
    cpu: cpus()[0].model,
    kernel: release(),
    memory: Math.round(totalmem() / 2 ** 30),
    runs,
    seconds,
  };
  const out = options.out ?? join(root, 'target/bench', `${about.date.replace(/[:.]/g, '-')}.json`);
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, `${JSON.stringify({ about, results }, null, 1)}\n`);
  console.log(report({ about, results }));
  console.error(`raw results: ${out}`);
} else {
  console.log(readFileSync(self, 'utf8').split('\n').slice(1, 9).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(['help', undefined].includes(command) ? 0 : 2);
}
