#!/usr/bin/env node
// Compares our AVIF files with those that Next.js makes with sharp (CAC-7): size, nearness and processor time.
// usage: node bench/avif.mjs run [--out <file.json>]
//        node bench/avif.mjs help        this text
// 8 photos of picsum.photos (3000x2000, kept in target/bench/photos) at the widths where the encoder changes
// its preset. Both encoders get the same pixels. Ours runs as the server runs it, with a given number of
// threads, at 4 qualities, so that the size at the nearness of sharp's file can be told. 6 files at a time, about 2 minutes.
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { loadavg } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs, promisify } from 'node:util';
import { psnr, ratio, sizeAt, ssim } from './lib/pictures.mjs';

const exec = promisify(execFile);
const self = fileURLToPath(import.meta.url);
const root = join(dirname(self), '..');
const binary = join(root, 'target/release/next-rs');
const { positionals: [command], values: options } = parseArgs({ allowPositionals: true, options: { out: { type: 'string' } } });
const PHOTOS = [10, 29, 57, 76, 103, 164, 237, 292];
// The last one that gets the better preset on 1 and on 3 threads, and the first that gets the fast one.
const CASES = [{ width: 1200, threads: 1 }, { width: 1920, threads: 3 }, { width: 1920, threads: 1 }];
const QUALITY = 75;
const AT_ONCE = 6;

/** What `optimizeImage` of Next.js makes with sharp, and its processor time in ms, in a process of its own. */
async function theirs(png) {
  const script = `const sharp = require('sharp'); sharp.concurrency(1); (async () => {
    const chunks = []; for await (const chunk of process.stdin) chunks.push(chunk);
    const before = process.cpuUsage(); const file = await sharp(Buffer.concat(chunks)).avif({ quality: ${Math.round((QUALITY * 50) / 80)}, effort: 3 }).toBuffer();
    const { user, system } = process.cpuUsage(before); process.stderr.write(String((user + system) / 1000)); process.stdout.write(file); })();`;
  const running = exec(process.execPath, ['-e', script], { cwd: join(root, 'compat/oracle'), encoding: 'buffer', maxBuffer: 1 << 28 });
  running.child.stdin.end(png);
  const { stdout, stderr } = await running;
  return { file: stdout, cpu: Number(stderr) };
}

/** What `next-rs optimize-image` makes, and its processor time in ms. */
async function ours(png, { width, threads }, quality) {
  const script = 'TIMEFORMAT="%U %S"; time "$0" "$@"';
  const args = ['-c', script, binary, 'optimize-image', 'png', 'avif', width, quality, 0, false, 7, threads].map(String);
  const running = exec('bash', args, { encoding: 'buffer', maxBuffer: 1 << 28 });
  running.child.stdin.end(png);
  const { stdout, stderr } = await running;
  const [user, system] = stderr.toString().trim().split('\n').at(-1).split(' ').map(Number);
  return { file: stdout, cpu: (user + system) * 1000 };
}

if (command === 'run') {
  await exec('cargo', ['build', '--release', '--locked', '-p', 'next-rs-cli'], { cwd: root });
  const sharp = createRequire(join(root, 'compat/oracle/package.json'))('sharp');
  sharp.concurrency(1);
  const folder = join(root, 'target/bench/photos');
  mkdirSync(folder, { recursive: true });
  await Promise.all(PHOTOS.map(async (id) => {
    const path = join(folder, `${id}.jpg`);
    if (existsSync(path)) return;
    const answer = await fetch(`https://picsum.photos/id/${id}/3000/2000.jpg`);
    if (!answer.ok) throw new Error(`photo ${id}: ${answer.status}`);
    writeFileSync(path, Buffer.from(await answer.arrayBuffer()));
  }));
  const pixels = async (file) => (await sharp(file).toColourspace('srgb').removeAlpha().raw().toBuffer({ resolveWithObject: true }));
  const load = [loadavg()[0]];
  const results = [];
  const jobs = [];
  for (const width of new Set(CASES.map((c) => c.width))) {
    for (const id of PHOTOS) {
      const png = await sharp(join(folder, `${id}.jpg`)).resize(width).png({ compressionLevel: 1 }).toBuffer();
      const { data, info } = await pixels(png);
      const add = (about, make) => jobs.push(async () => {
        const { file, cpu } = await make();
        const made = (await pixels(file)).data;
        results.push({ photo: id, width, ...about, cpu, size: file.length, psnr: psnr(data, made), ssim: ssim(data, made, info.width, info.height) });
      });
      add({ encoder: 'sharp' }, () => theirs(png));
      for (const { threads } of CASES.filter((c) => c.width === width)) {
        for (const quality of [QUALITY - 8, QUALITY, QUALITY + 8, QUALITY + 16]) add({ encoder: 'next-rs', threads, quality }, () => ours(png, { width, threads }, quality));
      }
    }
  }
  await Promise.all(Array.from({ length: AT_ONCE }, async () => {
    for (let job; (job = jobs.shift()); ) await job();
  }));
  load.push(loadavg()[0]);
  // The website may change its photos one day.
  const photos = Object.fromEntries(PHOTOS.map((id) => [id, createHash('sha256').update(readFileSync(join(folder, `${id}.jpg`))).digest('hex')]));
  const commit = (await exec('git', ['describe', '--always', '--dirty'], { cwd: root })).stdout.trim();
  const out = options.out ?? join(root, 'target/bench/avif.json');
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, `${JSON.stringify({ about: { date: new Date().toISOString(), commit, load, photos }, results }, null, 1)}\n`);
  console.log('| Width, threads | Size | at the same PSNR | at the same SSIM | CPU time | Most CPU, s |\n| --- | --- | --- | --- | --- | --- |');
  for (const { width, threads } of CASES) {
    const of = PHOTOS.map((id) => {
      const all = results.filter((r) => r.photo === id && r.width === width);
      const mine = all.filter((r) => r.threads === threads);
      return { mine, plain: mine.find((r) => r.quality === QUALITY), sharp: all.find((r) => r.encoder === 'sharp') };
    });
    const at = (by) => ratio(of.map(({ mine, sharp: their }) => sizeAt(mine.map((r) => ({ size: r.size, near: r[by] })), their[by]) / their.size));
    const cells = [ratio(of.map((o) => o.plain.size / o.sharp.size)), at('psnr'), at('ssim'), ratio(of.map((o) => o.plain.cpu / o.sharp.cpu))];
    console.log(`| ${width}, ${threads} | ${cells.map((c) => `${(c * 100).toFixed(0)}%`).join(' | ')} | ${(Math.max(...of.map((o) => o.plain.cpu)) / 1000).toFixed(1)} |`);
  }
  console.error(`raw results: ${out}`);
} else {
  console.log(readFileSync(self, 'utf8').split('\n').slice(1, 8).map((l) => l.replace(/^\/\/ ?/, '')).join('\n'));
  process.exit(['help', undefined].includes(command) ? 0 : 2);
}
