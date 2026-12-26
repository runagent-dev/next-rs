#!/usr/bin/env node
// Compares how next-rs and `next start` make optimized images (CAC-7): time, CPU, size and memory.
// usage: node bench/images.mjs run [--runs 3] [--out <file.json>]
//        node bench/images.mjs help        this text
// Each run starts both servers with an empty cache on CPUs 0 and 1, and asks for 12 photos of 3000x2000 pixels
// in each format, 4 at a time. bench/run.mjs measures images that a server has already. Memory is the sum
// of PSS over all processes, sampled each 50 ms. CPU time includes that of processes that ended.
import { execFile, spawn } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { cpus, loadavg } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs, promisify } from 'node:util';
import { median } from './lib/stats.mjs';

const exec = promisify(execFile);
const self = fileURLToPath(import.meta.url);
const root = join(dirname(self), '..');
const { positionals: [command], values: options } = parseArgs({ allowPositionals: true, options: { runs: { type: 'string', default: '3' }, out: { type: 'string' } } });
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const PORT = 4871;
const COUNT = 12;
const oracle = join(root, 'compat/oracle');
const binary = join(root, 'target/release/next-rs');
const SYSTEMS = {
  'next start': [process.execPath, join(oracle, 'node_modules/next/dist/bin/next'), 'start', '-H', '127.0.0.1', '-p', String(PORT)],
  'next-rs': [binary, 'start', '.next-rs', '-H', '127.0.0.1', '-p', String(PORT)],
};
const FORMATS = { avif: 'image/avif', webp: 'image/webp', jpeg: '*/*' };

/** A picture with large shapes and fine texture, different for each `n`. */
async function photo(sharp, n) {
  const [width, height] = [3000, 2000];
  const noise = await sharp({ create: { width: 750, height: 500, channels: 3, background: '#888', noise: { type: 'gaussian', mean: 128, sigma: 40 } } }).resize(width, height).png().toBuffer();
  const shapes = Array.from({ length: 40 }, (_, i) => `<circle cx="${(i * 397 + n * 211) % width}" cy="${(i * 263 + n * 97) % height}" r="${60 + ((i * 53) % 300)}" fill="hsl(${(i * 47 + n * 30) % 360} 60% 50%)" fill-opacity="0.6"/>`);
  const drawing = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}">${shapes.join('')}</svg>`);
  return sharp(noise).composite([{ input: drawing }]).jpeg({ quality: 90 }).toBuffer();
}

function family(pid) {
  const parents = new Map();
  for (const name of readdirSync('/proc').filter((n) => /^\d+$/.test(n))) {
    try {
      parents.set(Number(name), Number(readFileSync(`/proc/${name}/stat`, 'utf8').replace(/^.*\) /, '').split(' ')[1]));
    } catch {} // It ended meanwhile.
  }
  const all = [pid];
  for (const one of all) for (const [child, parent] of parents) if (parent === one) all.push(child);
  return all;
}
function pss(pid) {
  let sum = 0;
  for (const p of family(pid)) {
    try {
      sum += Number(/^Pss:\s+(\d+)/m.exec(readFileSync(`/proc/${p}/smaps_rollup`, 'utf8'))?.[1] ?? 0) / 1024;
    } catch {}
  }
  return sum;
}
/** In milliseconds, with the children that ended. */
function cpu(pid) {
  let sum = 0;
  for (const p of family(pid)) {
    try {
      sum += readFileSync(`/proc/${p}/stat`, 'utf8').replace(/^.*\) /, '').split(' ').slice(11, 15).reduce((a, b) => a + Number(b), 0) * 10;
    } catch {}
  }
  return sum;
}

async function measure(dir, system) {
  for (const cache of ['.next/cache/images', '.next-rs/cache/images']) rmSync(join(dir, cache), { recursive: true, force: true });
  const child = spawn('taskset', ['-c', '0,1', ...SYSTEMS[system]], { cwd: dir, stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, NODE_ENV: 'production', NEXT_TELEMETRY_DISABLED: '1' } });
  const exited = new Promise((resolve) => child.once('exit', resolve));
  let log = '';
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (d) => (log += d));
  const result = { system, load: loadavg()[0] };
  try {
    for (const began = Date.now(); !/ready/i.test(log); await pause(10)) if (child.exitCode !== null || Date.now() - began > 30_000) throw new Error(`${system} did not start:\n${log}`);
    for (const [format, accept] of Object.entries(FORMATS)) {
      const times = [];
      let [bytes, peak, next] = [0, 0, 0];
      const sampler = setInterval(() => (peak = Math.max(peak, pss(child.pid))), 50);
      const [before, start] = [cpu(child.pid), performance.now()];
      await Promise.all(Array.from({ length: 4 }, async () => {
        while (next < COUNT) {
          const [n, began] = [next++, performance.now()];
          const answer = await fetch(`http://127.0.0.1:${PORT}/_next/image?url=%2Fphoto-${n}.jpg&w=1080&q=75`, { headers: { accept } });
          bytes += (await answer.arrayBuffer()).byteLength;
          const type = answer.headers.get('content-type');
          if (type !== `image/${format}` || answer.headers.get('x-nextjs-cache') !== 'MISS') throw new Error(`${system}: ${answer.status} ${type}\n${log}`);
          times.push(performance.now() - began);
        }
      })).finally(() => clearInterval(sampler));
      result[format] = { seconds: (performance.now() - start) / 1000, cpu: (cpu(child.pid) - before) / COUNT, time: median(times), kb: bytes / COUNT / 1000, peak };
    }
    await pause(5000);
    result.after = pss(child.pid);
  } finally {
    child.kill('SIGTERM');
    await exited;
  }
  return result;
}

if (command === 'run') {
  await exec('cargo', ['build', '--release', '--locked', '-p', 'next-rs-cli'], { cwd: root });
  const dir = join(oracle, '.work-bench-making');
  const results = [];
  try {
    rmSync(dir, { recursive: true, force: true });
    cpSync(join(root, 'bench/apps/images'), dir, { recursive: true });
    writeFileSync(join(dir, 'next.config.mjs'), "export default { images: { formats: ['image/avif', 'image/webp'] } };\n");
    const sharp = createRequire(join(oracle, 'package.json'))('sharp');
    await Promise.all(Array.from({ length: COUNT }, async (_, n) => writeFileSync(join(dir, `public/photo-${n}.jpg`), await photo(sharp, n))));
    await exec(binary, ['build', dir], { maxBuffer: 1 << 28 });
    for (let run = 0; run < Number(options.runs); run++) for (const system of Object.keys(SYSTEMS)) results.push({ run, ...(await measure(dir, system)) });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  const about = { date: new Date().toISOString(), commit: (await exec('git', ['describe', '--always', '--dirty'], { cwd: root })).stdout.trim(), cpu: cpus()[0].model, runs: Number(options.runs) };
  const out = options.out ?? join(root, 'target/bench', `images-${about.date.replace(/[:.]/g, '-')}.json`);
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, `${JSON.stringify({ about, results }, null, 1)}\n`);
  const of = (system, get) => {
    const all = results.filter((r) => r.system === system).map(get);
    return `${median(all).toFixed(0)} (${Math.min(...all).toFixed(0)}–${Math.max(...all).toFixed(0)})`;
  };
  console.log('| | next start | next-rs |\n| --- | --- | --- |');
  const row = (name, get) => console.log(`| ${name} | ${of('next start', get)} | ${of('next-rs', get)} |`);
  for (const format of Object.keys(FORMATS)) {
    row(`${format}: ms until an image is there`, (r) => r[format].time);
    row(`${format}: CPU ms for each image`, (r) => r[format].cpu);
    row(`${format}: kB of an image`, (r) => r[format].kb);
    row(`${format}: most MiB meanwhile`, (r) => r[format].peak);
  }
  row('MiB 5 s later', (r) => r.after);
  console.error(`raw results: ${out}`);
} else {
  console.log(readFileSync(self, 'utf8').split('\n').slice(1, 8).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(['help', undefined].includes(command) ? 0 : 2);
}
