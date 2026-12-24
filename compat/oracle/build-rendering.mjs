#!/usr/bin/env node
// Oracle: runs `next build` of the pinned Next.js on a copy of one fixture app and prints, for
// each App Router route, whether the build made it static (prerendered, now or on first request)
// or dynamic (rendered on every request).
// usage: node compat/oracle/build-rendering.mjs <project-dir>
//
// This is the reference for the `rendering` field of `next-rs analyze`. Its output is the golden
// file <project-dir>/expected.rendering.json (scripts/oracle.sh regen). Never edit it by hand.
// The copy lives below compat/oracle, so the app resolves the pinned next and react.
import { execFileSync } from 'node:child_process';
import { cpSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const arg = process.argv[2];
if (!arg || arg === 'help' || arg === '--help') {
  console.error('usage: node compat/oracle/build-rendering.mjs <project-dir>');
  process.exit(arg ? 0 : 2);
}
const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(import.meta.url);
const work = mkdtempSync(join(here, '.work-'));
try {
  cpSync(resolve(arg), work, { recursive: true });
  execFileSync(process.execPath, [require.resolve('next/dist/bin/next'), 'build'], {
    cwd: work,
    env: { ...process.env, NEXT_TELEMETRY_DISABLED: '1' },
    stdio: ['ignore', 2, 2],
  });
  const read = (file) => JSON.parse(readFileSync(join(work, '.next', file), 'utf8'));
  const prerender = read('prerender-manifest.json');
  const isStatic = new Set([
    ...Object.entries(prerender.routes).map(([route, r]) => r.srcRoute ?? route),
    ...Object.keys(prerender.dynamicRoutes),
  ]);
  const routes = Object.values(read('app-path-routes-manifest.json'))
    .filter((route) => !route.startsWith('/_'))
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  const rendering = Object.fromEntries(routes.map((r) => [r, isStatic.has(r) ? 'static' : 'dynamic']));
  const oracle = `next@${require('next/package.json').version} build prerender-manifest`;
  process.stdout.write(`${JSON.stringify({ oracle, rendering }, null, 2)}\n`);
} finally {
  rmSync(work, { recursive: true, force: true });
}
