#!/usr/bin/env node
// Oracle: runs the route discovery of the pinned Next.js (next/dist/build/route-discovery.js)
// on one project directory and prints the routes as normalized JSON on stdout.
// usage: node compat/oracle/discover-routes.mjs <project-dir>
//
// This is the reference for crates/next-rs-analyzer route discovery. It calls the same function
// that `next build` calls, with the defaults of a production build. Its output is the golden file
// <project-dir>/expected.routes.json (scripts/oracle.sh regen). Never edit a golden by hand.
import { createRequire } from 'node:module';
import { relative, resolve } from 'node:path';

const require = createRequire(import.meta.url);
const { discoverRoutes } = require('next/dist/build/route-discovery');
const { findPagesDir } = require('next/dist/lib/find-pages-dir');

// The default of next.config.js `pageExtensions`.
const PAGE_EXTENSIONS = ['tsx', 'ts', 'jsx', 'js'];

const arg = process.argv[2];
if (!arg || arg === 'help' || arg === '--help') {
  console.error('usage: node compat/oracle/discover-routes.mjs <project-dir>');
  process.exit(arg ? 0 : 2);
}
const projectDir = resolve(arg);

const rel = (file) => relative(projectDir, file).split('\\').join('/');
// Plain code-unit order, not locale order, so the Rust side can sort the same way.
const cmp = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
const sort = (list) => list.sort((a, b) => cmp(a.route, b.route) || cmp(a.file, b.file));
const entries = (list, kind) => list.map((r) => ({ route: r.route, kind, file: rel(r.filePath) }));
const oracle = `next@${require('next/package.json').version} build/route-discovery discoverRoutes`;
const print = (value) => process.stdout.write(`${JSON.stringify({ oracle, ...value }, null, 2)}\n`);

// The same lookup as `next build`: ./app and ./pages, else ./src/app and ./src/pages.
let appDir;
let pagesDir;
try {
  ({ appDir, pagesDir } = findPagesDir(projectDir));
} catch (error) {
  // A project that `next build` refuses. The golden keeps Next's message.
  print({ error: String(error.message).replace(/^> /, '') });
  process.exit(0);
}
const isSrcDir = relative(projectDir, pagesDir || appDir || '').startsWith('src');

const result = await discoverRoutes({
  appDir,
  pagesDir,
  pageExtensions: PAGE_EXTENSIONS,
  isDev: false,
  baseDir: projectDir,
  isSrcDir,
});

print({
  app: sort([...entries(result.appRoutes, 'page'), ...entries(result.appRouteHandlers, 'route')]),
  pages: sort([...entries(result.pageRoutes, 'page'), ...entries(result.pageApiRoutes, 'api')]),
});
