// The Next.js build adapter of next-rs. `next-rs build` runs `next build` with NEXT_ADAPTER_PATH set
// to this file and NEXT_RS_OUT set to the output directory. It writes:
//
//   <out>/next-rs-manifest.json   the routes and outputs (crates/next-rs-protocol reads it)
//   <out>/files/                  every file the outputs need, at its path from the repository root
//
// Plain JavaScript, because Next.js loads it from the user's project without a build step.
import { cpSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, relative, resolve, sep } from 'node:path';

/** Increase it when an older server cannot read the manifest (BLD-4). */
const SCHEMA_VERSION = 1;

/** What next-rs cannot run yet, as "<name>: <reason>". Refused by name, never skipped (BLD-3). */
export function unsupported({ outputs, config, routing }) {
  const found = new Set();
  const functions = [...outputs.pages, ...outputs.pagesApi, ...outputs.appPages, ...outputs.appRoutes];
  for (const o of functions) {
    if (o.runtime === 'nodejs' || o.pathname.endsWith('.rsc')) continue;
    if (o.runtime === 'go') found.add(`${o.pathname}: is a Go route`);
    else found.add(`${o.pathname}: uses the Edge runtime`);
  }
  // Without it, a login check in middleware would be skipped.
  if (outputs.middleware) found.add(`${outputs.middleware.sourcePage ?? 'middleware'}: is middleware (proxy.ts), planned for Phase 4`);
  for (const phase of ['beforeFiles', 'afterFiles', 'fallback']) {
    for (const route of routing[phase]) {
      if (/^https?:/.test(route.destination ?? '')) found.add(`next.config rewrite ${route.source}: goes to another server, planned for Phase 4`);
    }
  }
  if (config.i18n) found.add('next.config i18n: planned for Phase 4');
  return [...found].sort();
}

/** The path as a browser sends it: each segment percent-encoded as `new URL()` does. */
const encodePath = (path) => new URL(path.split('/').map((s) => encodeURI(s).replace(/[?#]/g, encodeURIComponent)).join('/'), 'http://a').pathname;

/** The path of `assetPrefix`, which can be a whole URL. */
function assetPath(prefix = '') {
  const path = URL.canParse(prefix) ? new URL(prefix).pathname : prefix;
  return path.replace(/\/+$/, '');
}

const posix = (path) => path.split(sep).join('/');

function walk(dir, prefix = '') {
  if (!existsSync(dir)) return [];
  return readdirSync(join(dir, prefix), { withFileTypes: true }).flatMap((entry) => {
    const path = prefix ? `${prefix}/${entry.name}` : entry.name;
    const isDir = entry.isDirectory() || (entry.isSymbolicLink() && lstatSync(realpathSync(join(dir, path))).isDirectory());
    return isDir ? walk(dir, path) : [path];
  });
}

/** Copies a file, a folder or a link. A link stays a link: its target may come later. */
export function copy(from, to) {
  cpSync(from, to, { recursive: true, verbatimSymlinks: true });
  const { atimeMs, mtimeMs } = lstatSync(from);
  // The ETag of a file holds its time in whole milliseconds. `preserveTimestamps` can lose one.
  if (lstatSync(to).isFile()) utimesSync(to, atimeMs / 1000, Math.round(mtimeMs) / 1000);
}

function write(ctx, out) {
  const { outputs, routing, config, repoRoot, projectDir, distDir } = ctx;
  const next = createRequire(join(projectDir, 'package.json'));
  // Next.js's own content types and ETags, so that the responses equal those of `next start`.
  const { mime } = next('next/dist/compiled/send');
  const { generateETag } = next('next/dist/server/lib/etag');
  const contentType = (file) => {
    const type = mime.lookup(file);
    const charset = mime.charsets.lookup(type);
    return charset ? `${type}; charset=${charset}` : type;
  };

  const copied = new Set();
  /** Copies a file to its path from the repository root, links as links, and returns that path. */
  const add = (file) => {
    const to = posix(relative(repoRoot, file));
    if (to.startsWith('../')) throw new Error(`next-rs: ${file} is outside the repository root ${repoRoot}`);
    if (!copied.has(to)) {
      copied.add(to);
      copy(file, join(out, 'files', to));
    }
    return to;
  };

  const result = {};
  const byId = new Map();
  // The build names the home page of the Pages Router after its file.
  const pagePath = (pathname) => (pathname === `${config.basePath}/index` ? config.basePath || '/' : pathname);
  const kinds = { pages: 'pages', pagesApi: 'pagesApi', appPages: 'appPage', appRoutes: 'appRoute' };
  for (const [kind, o] of Object.keys(kinds).flatMap((list) => outputs[list].map((o) => [kinds[list], o]))) {
    for (const file of Object.values(o.assets)) add(file);
    const output = { type: 'function', kind, run: add(o.filePath) };
    const pathname = kind === 'pages' ? pagePath(o.pathname) : o.pathname;
    byId.set(o.id, { ...output, pathname });
    result[pathname] = output;
  }
  for (const file of walk(join(projectDir, 'public'))) {
    const path = join(projectDir, 'public', file);
    result[encodePath(`${config.basePath}/${file}`)] = { type: 'static', file: add(path), contentType: contentType(path), immutable: false };
  }
  const etagOf = (file) => generateETag(readFileSync(file, 'utf8'));
  const readJson = (file) => JSON.parse(readFileSync(file, 'utf8'));
  // The error page of the app itself. The build also makes one for apps without it, which
  // `next start` never uses.
  const ownErrorPage = '/500' in (existsSync(join(distDir, 'server/pages-manifest.json')) ? readJson(join(distDir, 'server/pages-manifest.json')) : {});
  const errorPath = `${config.basePath}/500`;
  for (const o of outputs.staticFiles) {
    if (o.pathname === errorPath && !ownErrorPage) continue;
    if (/\.html$/.test(o.filePath) && !o.pathname.startsWith(`${config.basePath}/_next/`)) {
      // A page without data: `next start` sends it as a page, not as a file.
      const headers = { 'content-type': ['text/html; charset=utf-8'] };
      const status = { [`${config.basePath}/404`]: 404, [errorPath]: 500 }[o.pathname] ?? 200;
      result[pagePath(o.pathname)] = { type: 'prerender', kind: 'pages', readOnly: true, bypassFor: [], page: { file: add(o.filePath), status, headers, etag: etagOf(o.filePath) } };
    } else if (o.filePath.endsWith('.body') && existsSync(o.filePath.replace(/body$/, 'meta'))) {
      // A file of the app folder, such as favicon.ico: `next start` sends it from its cache, as the
      // answer of a route handler. It never changes, so its cache tags mean nothing.
      const { status = 200, headers } = readJson(o.filePath.replace(/body$/, 'meta'));
      const kept = Object.entries(headers).filter(([k]) => k !== 'x-next-cache-tags').map(([k, v]) => [k, [v].flat()]);
      const page = { file: add(o.filePath), status, headers: { ...Object.fromEntries(kept), vary: [routing.rsc.varyHeader], 'x-nextjs-cache': ['HIT'] } };
      result[o.pathname] = { type: 'prerender', kind: 'appRoute', readOnly: true, bypassFor: [], page };
    } else {
      // The name of a service worker has no hash (`server/lib/router-server.ts`).
      const isWorker = o.pathname.startsWith(`${config.basePath}/_next/static/service-worker/`);
      const immutable = !isWorker && o.pathname.startsWith(`${config.basePath}/_next/static/`);
      const headers = { 'cache-control': ['public, max-age=0, must-revalidate'], 'service-worker-allowed': [config.basePath || '/'] };
      result[o.pathname] = { type: 'static', file: add(o.filePath), contentType: contentType(o.filePath), immutable, ...(isWorker && { headers }) };
    }
  }
  for (const o of outputs.prerenders) {
    const f = o.fallback;
    const parent = byId.get(o.parentOutputId);
    if (parent === undefined) throw new Error(`next-rs: the prerender ${o.pathname} has no function ${o.parentOutputId}`);
    const file = f?.filePath && existsSync(f.filePath) ? f.filePath : undefined;
    // Static: complete, and nothing revalidates it by time. Next.js serves the others itself, from
    // its own cache, until the cache moves to the server (Phase 3).
    const isStatic = Boolean(file) && f.initialRevalidate === false && !f.postponedState && !/\[[^/]+\]/.test(o.pathname);
    const headers = Object.fromEntries(Object.entries(f?.initialHeaders ?? {}).map(([k, v]) => [k, [v].flat()]));
    if (parent.kind === 'pages') {
      // The build adds the headers of the App Router to every prerender.
      delete headers.vary;
      if (o.pathname.startsWith(`${config.basePath}/_next/data/`)) {
        headers['x-nextjs-matched-path'] = [parent.pathname.slice(config.basePath.length)];
      }
    }
    // For apps with Cache Components the build says `no-store` here, for hosts that render the rest of
    // the page. `next start` sends the time of the cache entry.
    if (isStatic && parent.kind === 'appPage' && o.pathname.endsWith('.rsc')) delete headers['cache-control'];
    // Next.js does not send it with a part of a page.
    if (o.pathname.endsWith('.segment.rsc')) delete headers['x-nextjs-stale-time'];
    result[o.pathname] = {
      type: 'prerender',
      kind: parent.kind,
      run: parent.run,
      // `base-server.ts` answers 405 to other methods, except for the pages of a dynamic App Router
      // route: it looks up their pattern, which is not a prerendered path.
      readOnly: parent.kind === 'pages' || (parent.kind === 'appPage' && !/\[[^/]+\]/.test(parent.pathname)),
      bypassFor: o.config.bypassFor ?? [],
      // With a cache handler of its own the app may share its cache with others, and only the handler
      // knows when an entry is old.
      ...(isStatic && !config.cacheHandler && {
        page: {
          file: add(file),
          status: f.initialStatus ?? 200,
          headers,
          // Next.js sends no ETag with RSC data.
          ...(/^(text\/html|application\/json)/.test(headers['content-type']?.[0]) && { etag: etagOf(file) }),
          hash: etagOf(file),
          bypassToken: o.config.bypassToken,
        },
      }),
    };
  }
  // The output for "not found". An App Router app has a function for it, and `/404` is its prerender
  // only when the build could make one.
  const prerendered = readJson(join(distDir, 'prerender-manifest.json')).routes;
  const [appNotFound, page404, error] = ['/_not-found', '/404', '/_error'].map((p) => config.basePath + p);
  let notFound = result[appNotFound] ?? result[page404] ?? result[error];
  if (result[appNotFound] && '/_not-found' in prerendered && result[page404]?.page) {
    const headers = { ...result[page404].page.headers, vary: [routing.rsc.varyHeader], 'x-nextjs-prerender': ['1'] };
    notFound = { ...notFound, type: 'prerender', readOnly: true, bypassFor: [], page: { ...result[page404].page, headers } };
  }
  if (!notFound) throw new Error('next-rs: the app has no routes');
  // The caches that the build filled. Without them the first request for a page with a timer renders
  // it again, and values that the build cached are lost (`file-system-cache.ts`).
  for (const cache of ['server/route-cache', 'cache/fetch-cache']) {
    for (const file of walk(join(distDir, cache))) add(join(distDir, cache, file));
  }
  // As `output: 'standalone'` does: the environment files, without the `.local` ones.
  for (const name of ['.env', '.env.production']) {
    if (existsSync(join(projectDir, name))) add(join(projectDir, name));
  }
  const env = next.resolve('@next/env', { paths: [dirname(realpathSync(next.resolve('next/package.json')))] });
  mkdirSync(join(out, 'env'), { recursive: true });
  cpSync(realpathSync(env), join(out, 'env/index.cjs'));

  const manifest = {
    schemaVersion: SCHEMA_VERSION,
    nextVersion: ctx.nextVersion,
    buildId: ctx.buildId,
    basePath: config.basePath,
    projectDir: posix(relative(repoRoot, projectDir)),
    distDir: posix(relative(projectDir, distDir)),
    compress: config.compress !== false,
    poweredByHeader: config.poweredByHeader !== false,
    // experimental.validateRSCRequestHeaders, on by default.
    validateRsc: config.experimental?.validateRSCRequestHeaders !== false,
    notFound,
    // For the worker, when a page throws: `_error`, and the app's own page for 500.
    error: { run: result[error]?.run, own: result[errorPath] },
    // Its path only: a request never has the host of a CDN.
    assetPrefix: assetPath(config.assetPrefix),
    // `next start` applies its own rules, such as the one for a trailing slash, before the app's.
    routing: { ...routing, beforeMiddleware: routing.beforeMiddleware.toSorted((a, b) => Number(b.priority ?? 0) - Number(a.priority ?? 0)) },
    outputs: result,
  };
  writeFileSync(join(out, 'next-rs-manifest.json'), `${JSON.stringify(manifest, null, 1)}\n`);
}

export default {
  name: 'next-rs',
  async onBuildComplete(ctx) {
    const out = resolve(process.env.NEXT_RS_OUT ?? join(ctx.projectDir, '.next-rs'));
    // Only what this adapter writes; the directory may hold other files of `next-rs build`.
    for (const name of ['files', 'env', 'next-rs-manifest.json']) rmSync(join(out, name), { recursive: true, force: true });
    const refused = unsupported(ctx);
    if (refused.length > 0) {
      throw new Error(`next-rs cannot run this app:\n${refused.map((r) => `  - ${r}`).join('\n')}`);
    }
    mkdirSync(out, { recursive: true });
    write(ctx, out);
    const { images } = ctx.config;
    if (!images.unoptimized && images.loader === 'default') {
      console.warn('next-rs: next/image does not work yet: the server answers /_next/image with 501. If the app uses it, set images.unoptimized in next.config.');
    }
  },
};
