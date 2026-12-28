// The Next.js build adapter of next-rs. `next-rs build` runs `next build` with NEXT_ADAPTER_PATH set
// to this file and NEXT_RS_OUT set to the output directory. It writes:
//
//   <out>/next-rs-manifest.json   the routes and outputs (crates/next-rs-protocol reads it)
//   <out>/files/                  every file the outputs need, at its path from the repository root
//
// Plain JavaScript, because Next.js loads it from the user's project without a build step.
import { cpSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { basename, dirname, join, relative, resolve, sep } from 'node:path';

/** Increase it when an older server cannot read the manifest (BLD-4). */
const SCHEMA_VERSION = 4;

/** As `handleNextImageRequest`: only with the default loader. */
const usesOptimizer = ({ images }) => !images.unoptimized && images.loader === 'default';

/**
 * What the server needs to know for `next/image` (crates/next-rs-protocol reads it). `manifest` is
 * `images` of `.next/images-manifest.json`: there the patterns are regular expressions already.
 */
export function imageSettings({ images, experimental = {} }, manifest) {
  // `validateParams`: this mode has fewer formats. We do not have the mode itself.
  const safe = experimental.imgOptSafeMode?.nextImage;
  const formats = images.formats ?? ['image/webp'];
  return {
    widths: [...(images.deviceSizes ?? []), ...(images.imageSizes ?? [])],
    qualities: images.qualities,
    formats: safe ? formats.filter((type) => type !== 'image/avif') : formats,
    minimumCacheTtl: images.minimumCacheTTL,
    domains: images.domains ?? [],
    remotePatterns: manifest.remotePatterns ?? [],
    localPatterns: manifest.localPatterns,
    maximumRedirects: images.maximumRedirects,
    maximumResponseBody: images.maximumResponseBody,
    maximumDiskCacheSize: images.maximumDiskCacheSize,
    allowLocalIp: images.dangerouslyAllowLocalIP,
    allowSvg: images.dangerouslyAllowSVG,
    contentSecurityPolicy: images.contentSecurityPolicy,
    contentDisposition: images.contentDispositionType,
    maxInputPixels: experimental.imgOptMaxInputPixels,
    timeoutInSeconds: experimental.imgOptTimeoutInSeconds ?? 7,
    mozjpeg: experimental.imgOptMozjpeg !== false,
    concurrency: experimental.imgOptConcurrency || undefined,
    keep: experimental.isrFlushToDisk !== false,
  };
}

/** What next-rs cannot run yet, as "<name>: <reason>". Refused by name, never skipped (BLD-3). */
export function unsupported({ outputs, config = {} }) {
  const found = new Set();
  const functions = [...outputs.pages, ...outputs.pagesApi, ...outputs.appPages, ...outputs.appRoutes];
  for (const o of functions) {
    if (o.runtime === 'nodejs' || o.pathname.endsWith('.rsc')) continue;
    if (o.runtime === 'go') found.add(`${o.pathname}: is a Go route`);
    else found.add(`${o.pathname}: uses the Edge runtime`);
  }
  // Without it, a login check in middleware would be skipped.
  if (outputs.middleware?.runtime === 'go') found.add('proxy.go: is middleware in Go');
  // With `i18n`, a page of the Pages Router has an address in each language, and the app folder can have a page
  // there too. `next start` chooses by how the client wrote the address. We know one page for each.
  const { locales = [], defaultLocale, domains = [] } = config.i18n ?? {};
  const defaults = new Set([defaultLocale, ...(domains ?? []).map((domain) => domain.defaultLocale)]);
  const appIds = new Set([...outputs.appPages, ...outputs.appRoutes].map((o) => o.id));
  const [ofApp, ofPages] = [true, false].map((isApp) => (outputs.prerenders ?? []).filter((o) => appIds.has(o.parentOutputId) === isApp));
  const pages = [...outputs.pages, ...outputs.pagesApi, ...ofPages, ...(outputs.staticFiles ?? []).filter((o) => o.filePath.endsWith('.html'))].map((o) => o.pathname);
  const base = config.basePath ?? '';
  const inside = (path) => path.slice(base.length);
  // What the build made in a language has it in the address already. The default one can be left out.
  const localized = new Set(pages.flatMap((path) => {
    const [, first, rest] = /^\/([^/]*)(.*)$/.exec(inside(path)) ?? [];
    if (locales.includes(first)) return defaults.has(first) ? [path, `${base}${rest || '/'}`] : [path];
    return [path, ...locales.map((locale) => `${base}/${locale}${inside(path) === '/' ? '' : inside(path)}`)];
  }));
  const appPaths = [...outputs.appPages, ...outputs.appRoutes, ...ofApp].map((o) => o.pathname);
  for (const path of appPaths) {
    const isError = /^\/(404|500|_error|_not-found)$/.test(inside(path).replace(/^\/([^/]+)(?=\/)/, (first, name) => (locales.includes(name) ? '' : first)));
    if (locales.length > 0 && !isError && localized.has(path)) found.add(`${path}: is a page of the app folder and, with i18n, of the pages folder`);
  }
  return [...found].sort();
}

/** The path as a browser sends it: each segment percent-encoded as `new URL()` does. */
const encodePath = (path) => new URL(path.split('/').map((s) => encodeURI(s).replace(/[?#]/g, encodeURIComponent)).join('/'), 'http://a').pathname;

/** The path of `assetPrefix`, which can be a whole URL. */
function assetPath(prefix = '') {
  const path = URL.canParse(prefix) ? new URL(prefix).pathname : prefix;
  return path.replace(/\/+$/, '');
}

/**
 * `next start` names what a condition without a value finds after the letters of its key
 * (`getSafeParamName`). The build uses the whole key, which then is no name for a parameter.
 * The rule for the build with those names, or `undefined` when it has none.
 */
function withNames(rule) {
  if (!rule.has?.some((c) => !c.value && c.key)) return undefined;
  const has = rule.has.flatMap((c) => {
    if (c.value || !c.key) return [c];
    const key = (c.type === 'header' ? c.key.toLowerCase() : c.key).replace(/[^a-zA-Z]/g, '');
    return key ? [{ ...c, key }] : [];
  });
  return { ...rule, has };
}

/**
 * The rules as `next start` applies them.
 *
 * - Its own redirects, such as the one for a trailing slash, come before those of the app, and after all headers.
 * - The build lets dynamic routes end in `.rsc`, for hosts that ask for RSC data by name. In
 *   `next start` that is part of the parameter.
 * - Of a rewrite, the build keeps no difference between the query of the author and the parameters
 *   that it adds from the source (`convertRewrites`).
 * - The build adds them when the path of the destination has no parameter, and `next start` when it has none
 *   that the request has (`prepareDestination`). So `/a/:id/:path*` to `/b/:path*` adds `id` for `/a/1`.
 * - The build keeps one header of a name, so only the last cookie of a rule. `next start` sends them all.
 * - Redirects do not apply to `/_next` (`buildCustomRoute` in server/lib/router-utils/filesystem.ts).
 * - With `i18n`, the build puts a locale before every dynamic route, whatever it is, and before those of
 *   the app folder (`appRoutes`), which have none.
 */
export function routingRules(routing, rewrites, { basePath = '', caseSensitive = false, i18n, appRoutes = [], convert, redirects = [], headers = [] } = {}) {
  const suffix = /\((\\\.rsc\|\\\.segments\/\.\+\\\.segment\\\.rsc)(\|?)\)/;
  const anyLocale = '(?<nextLocale>[^/]{1,})';
  const withLocale = (route) => {
    if (!i18n) return route;
    if (appRoutes.includes(route.source)) return { ...route, sourceRegex: route.sourceRegex.replace(`[/]?${anyLocale}`, ''), destination: route.destination.replace('/$nextLocale', '') };
    return { ...route, sourceRegex: route.sourceRegex.replace(anyLocale, `(?<nextLocale>${i18n.locales.map((l) => l.replace(/[^\w-]/g, '\\$&')).join('|')})`) };
  };
  const dynamicRoutes = routing.dynamicRoutes.map(withLocale).flatMap((route) => {
    const found = suffix.exec(route.sourceRegex);
    if (!found) return /\.segment\.rsc/.test(route.destination ?? '') ? [] : [route];
    // Only for RSC data.
    if (!found[2]) return [];
    return [{ ...route, sourceRegex: route.sourceRegex.replace(found[0], ''), destination: route.destination.replace(/\$\d+(?=\?|$)/, '') }];
  });
  const assets = `${basePath}/_next`.replaceAll('/', '\\/');
  const orderOf = ({ status, priority }) => (status === undefined ? 0 : priority ? 1 : 2);
  const isRedirect = (route) => route.status >= 300 && route.status < 400 && !route.priority;
  /** The parameters that a text of next.config has as one value: `:tag`, and not `:tag*` or `:tag+`. */
  const singleIn = (text) => [...text.matchAll(/:([a-z_]\w*)(?:\([^)]*\))?(?![\w*+(])/gi)].map(([, name]) => name);
  /** Only a condition on the query can find several values for a parameter. */
  const withSingle = (route, text) => {
    const found = (route.has ?? []).filter((c) => c.type === 'query' && !c.value).map((c) => c.key.replace(/[^a-zA-Z]/g, ''));
    const single = [...new Set(singleIn(text))].filter((name) => found.includes(name));
    return single.length > 0 ? { ...route, single } : route;
  };
  const isCookie = ({ key }) => key.toLowerCase() === 'set-cookie';
  // The build converts them one by one, first the headers (`onBuildComplete` in build/adapter/build-complete.ts).
  const written = [...headers, ...redirects];
  const asWritten = (route, at) => {
    const rule = written[at];
    if (rule?.source !== route.source || rule.internal) return route;
    const named = withNames(rule) ?? rule;
    if (rule.destination !== undefined) return withSingle({ ...route, headers: convert.convertRedirects([named], 307)[0].headers }, rule.destination);
    const headersOf = (all) => convert.convertHeaders([{ ...named, headers: all }])[0].headers;
    const cookies = rule.headers.filter(isCookie);
    const several = cookies.length > 1 && { cookies: cookies.flatMap((cookie) => Object.values(headersOf([cookie]))) };
    const own = { ...route, headers: headersOf(several ? rule.headers.filter((header) => !isCookie(header)) : rule.headers), ...several };
    return withSingle(own, rule.headers.map(({ key, value }) => `${key} ${value}`).join(' '));
  };
  const beforeMiddleware = routing.beforeMiddleware.map(asWritten).map((route) => (
    isRedirect(route) ? { ...route, sourceRegex: route.sourceRegex.replace('^', `^(?!${assets})`) } : route
  ));
  // A rule for all locales. The locale is no parameter of the app (`prepareDestination`).
  const keepsLocale = (route) => {
    if (!i18n || !route.source?.includes('/:nextInternalLocale(') || !route.destination) return route;
    const destination = route.destination.replace(/([?&])nextInternalLocale=(\$|%24)\w+(&|$)/, (_, before, __, after) => (after ? before : ''));
    return { ...route, destination, ...(new RegExp(`^${basePath}/\\$1(?=[/?]|$)`).test(destination) && { keepsLocale: true }) };
  };
  const namesOf = (pairs) => pairs.map((pair) => decodeURIComponent(pair.split('=')[0]));
  const destinationOf = (rule) => convert.convertRewrites([rule], ['nextInternalLocale'])[0].dest;
  /** What goes into the query when the request has none of the parameters in the path (`groups`). */
  const whenAbsent = (route, rule, isList) => {
    const locale = route.source.includes('/:nextInternalLocale(') ? '1' : undefined;
    const groups = [...route.destination.split('?')[0].matchAll(/\$(\w+)/g)].map(([, name]) => name).filter((name) => name !== locale);
    // The value of a condition is always there.
    if (!/[*?]/.test(route.source) || groups.length === 0 || groups.some((name) => !/^\d+$/.test(name))) return undefined;
    const dest = destinationOf({ ...(withNames(rule) ?? rule), destination: '/' });
    const own = new Set(new URLSearchParams(rule.destination.split('?')[1]).keys());
    const pairs = (dest.split('?')[1] ?? '').split('&').filter(Boolean);
    // The locale is no parameter of the app.
    own.add('nextInternalLocale');
    const more = pairs.filter((pair) => !own.has(namesOf([pair])[0]) && !groups.includes(/^[^=]*=(?:\$|%24)(\d+)$/.exec(pair)?.[1]));
    if (more.length === 0) return undefined;
    return { groups, query: more.join('&'), added: namesOf(more), lists: namesOf(more).filter(isList) };
  };
  const withQuery = (phase) => routing[phase].map((built, at) => {
    // The build converts them one by one (`buildRewriteItem`), and two can have the same source.
    const rule = rewrites[phase]?.[at];
    if (rule?.source !== built.source || rule.internal) return keepsLocale(built);
    const named = withNames(rule);
    const route = keepsLocale(named ? { ...built, destination: destinationOf(named) } : built);
    const written = rule.destination;
    const ownQuery = [...new URLSearchParams(written.split('?')[1])].length;
    const added = namesOf((route.destination.split('?')[1] ?? '').split('&').slice(ownQuery));
    const isList = (name) => new RegExp(`:${name}(\\(.*\\))?[*+]`).test(route.source);
    return { ...withSingle(route, written), ownQuery, added: added.filter(Boolean), lists: added.filter((name) => name && isList(name)), whenAbsent: whenAbsent(route, rule, isList) };
  });
  return {
    ...routing,
    // With middleware, `next start` knows the data of a page under the address of the page
    // (`middleware_next_data` in resolve-routes.ts), also without a pages folder.
    // Without it, a page has no data under an address without a locale (`handleNextDataRequest`).
    ...((routing.middlewareMatchers?.length > 0 || i18n) && { shouldNormalizeNextData: routing.middlewareMatchers?.length > 0 }),
    ...(caseSensitive && { caseSensitive }),
    beforeMiddleware: beforeMiddleware.toSorted((a, b) => orderOf(a) - orderOf(b)),
    beforeFiles: withQuery('beforeFiles'),
    afterFiles: withQuery('afterFiles'),
    fallback: withQuery('fallback'),
    // Without the rule of the build for files with a hash in the name. The server has it, and then
    // knows which headers are those of the app, which win.
    ...(routing.onMatch && { onMatch: routing.onMatch.filter((route) => route.source || !/_next\/static/.test(route.sourceRegex)) }),
    dynamicRoutes,
  };
}

/** Middleware: what the server and the worker need to run it (`runMiddleware` in server/next-server.ts). */
function middlewareOf({ outputs, config, distDir }, { add }) {
  const { middleware } = outputs;
  if (!middleware) return undefined;
  const isEdge = middleware.runtime === 'edge';
  for (const file of Object.values({ ...middleware.assets, ...middleware.wasmAssets })) add(file);
  if (isEdge) add(join(distDir, 'server/middleware-manifest.json'));
  return {
    run: add(middleware.filePath),
    runtime: middleware.runtime,
    // `DEFAULT_BODY_CLONE_SIZE_LIMIT` in server/body-streams.ts
    bodyLimit: config.experimental?.proxyClientMaxBodySize ?? 10 * 1024 * 1024,
    skipUrlNormalize: Boolean(config.skipProxyUrlNormalize),
    nextConfig: { basePath: config.basePath, i18n: config.i18n ?? undefined, trailingSlash: config.trailingSlash, experimental: config.experimental },
    assetToken: config.supportsImmutableAssets ? '' : config.deploymentId,
  };
}

const NO_STORE = 'private, no-cache, no-store, max-age=0, must-revalidate';

const isDynamic = (pathname) => /\[[^/]+\]/.test(pathname);

const posix = (path) => path.split(sep).join('/');

function walk(dir, prefix = '') {
  if (!existsSync(dir)) return [];
  return readdirSync(join(dir, prefix), { withFileTypes: true }).flatMap((entry) => {
    const path = prefix ? `${prefix}/${entry.name}` : entry.name;
    // `next build` skips a link to nothing.
    if (entry.isSymbolicLink() && !existsSync(join(dir, path))) return [];
    const isDir = entry.isDirectory() || (entry.isSymbolicLink() && lstatSync(realpathSync(join(dir, path))).isDirectory());
    return isDir ? walk(dir, path) : [path];
  });
}

/** Copies a file, a folder or a link. A link stays a link: its target may come later. */
export function copy(from, to, { follow = false } = {}) {
  // `cpSync` with `dereference` still copies a link inside a folder as a link; this is one file.
  cpSync(follow ? realpathSync(from) : from, to, { recursive: true, verbatimSymlinks: true });
  const { atimeMs, mtimeMs } = follow ? statSync(from) : lstatSync(from);
  // The ETag of a file holds its time in whole milliseconds. `preserveTimestamps` can lose one.
  if (lstatSync(to).isFile()) utimesSync(to, atimeMs / 1000, Math.round(mtimeMs) / 1000);
}

/**
 * The package.json without its `bun` conditions, or `undefined` when it has none. The build traced the
 * files that Node loads. Bun would look for others, which are not in the output (`react-dom/server`).
 */
export function withoutBun(pkg) {
  let found = false;
  const strip = (value) => {
    if (Array.isArray(value)) return value.map(strip);
    if (value === null || typeof value !== 'object') return value;
    // A path starts with `.` and an import with `#`, so this is a condition.
    found ||= 'bun' in value;
    return Object.fromEntries(Object.entries(value).filter(([key]) => key !== 'bun').map(([key, v]) => [key, strip(v)]));
  };
  const { exports, imports } = pkg;
  const result = { ...pkg, ...(exports && { exports: strip(exports) }), ...(imports && { imports: strip(imports) }) };
  return found ? result : undefined;
}

/**
 * The folder that holds everything the app needs. Next.js finds `repoRoot` from lockfiles, and
 * `outputFileTracingRoot` or `turbopack.root` can be above it.
 */
export function rootOf({ repoRoot, config }) {
  const tracing = config.outputFileTracingRoot;
  if (!tracing) return repoRoot;
  let root = resolve(repoRoot);
  while (relative(root, resolve(tracing)).startsWith('..')) root = dirname(root);
  return root;
}

/** The files of Next.js that load when `entry` does, which the build does not name for an adapter. */
async function traced(next, entry, base) {
  const { nodeFileTrace } = next('next/dist/compiled/@vercel/nft');
  const { fileList } = await nodeFileTrace([next.resolve(entry)], { base });
  return [...fileList].map((file) => join(base, file));
}

async function write(ctx, out) {
  const { outputs, routing, config, projectDir, distDir } = ctx;
  const repoRoot = rootOf(ctx);
  const next = createRequire(join(projectDir, 'package.json'));
  // Next.js's own content types and ETags, so that the responses equal those of `next start`.
  const { mime } = next('next/dist/compiled/send');
  const { generateETag } = next('next/dist/server/lib/etag');
  const { getRouteCacheKey } = next('next/dist/server/lib/route-cache-key');
  const contentType = (file) => {
    const type = mime.lookup(file);
    const charset = mime.charsets.lookup(type);
    return charset ? `${type}; charset=${charset}` : type;
  };

  const copied = new Set();
  /** Copies a file to its path from the repository root, links as links, and returns that path. */
  const add = (file, options) => {
    const to = posix(relative(repoRoot, file));
    if (to.startsWith('../')) throw new Error(`next-rs: ${file} is outside the repository root ${repoRoot}`);
    if (!copied.has(to)) {
      copied.add(to);
      const target = join(out, 'files', to);
      copy(file, target, options);
      if (basename(to) === 'package.json' && lstatSync(target).isFile()) {
        const text = readFileSync(target, 'utf8');
        const changed = text.includes('"bun"') && withoutBun(JSON.parse(text));
        if (changed) writeFileSync(target, `${JSON.stringify(changed, null, 2)}\n`);
      }
    }
    return to;
  };

  const result = {};
  /** What has no URL of its own: see `data` in crates/next-rs-protocol. */
  const data = {};
  const byId = new Map();
  /** An output of the build for RSC data. Its page has the same name without the end. */
  const names = new Set(Object.values(outputs).flat().map((o) => o?.pathname));
  const isData = ({ pathname }) => {
    const page = /^(.*?)(\.segments\/.+\.segment)?\.rsc$/.exec(pathname)?.[1];
    return page !== undefined && (names.has(page) || (page === `${config.basePath}/index` && names.has(config.basePath || '/')));
  };
  // The build names the home page of the Pages Router after its file.
  // `denormalizePagePath`
  const dataPrefix = `${config.basePath}/_next/data/`;
  const pagePath = (pathname) => {
    // The build names data after the file too, and `next start` finds it by the page.
    const dataOfIndex = `${dataPrefix}${ctx.buildId}/index/`;
    if (pathname.startsWith(dataOfIndex) && !isDynamic(pathname)) return `${dataPrefix}${ctx.buildId}/${pathname.slice(dataOfIndex.length)}`;
    const page = pathname.slice(config.basePath.length);
    if (page === '/index') return config.basePath || '/';
    return page.startsWith('/index/') && !isDynamic(page) ? config.basePath + page.slice('/index'.length) : pathname;
  };
  // `i18n` of next.config: the build names a page of the Pages Router for each locale.
  const locales = config.i18n?.locales ?? [];
  const pageOfData = (pathname) => {
    const [, page] = pathname.startsWith(dataPrefix) ? /^[^/]+(\/.*)\.json$/.exec(pathname.slice(dataPrefix.length)) ?? [] : [];
    return page ?? pathname.slice(config.basePath.length);
  };
  const localeOf = (pathname) => locales.find((locale) => locale === pageOfData(pathname).split('/')[1]);
  const withLocale = (pathname, locale) => {
    if (!locale) return pathname;
    const page = pathname.slice(config.basePath.length);
    return `${config.basePath}/${locale}${page === '/' ? '' : page}`;
  };
  const withoutLocale = (pathname) => (localeOf(pathname) ? `${config.basePath}${pathname.slice(config.basePath.length).replace(/^\/[^/]+/, '')}` : pathname);
  const kinds = { pages: 'pages', pagesApi: 'pagesApi', appPages: 'appPage', appRoutes: 'appRoute' };
  for (const [kind, o] of Object.keys(kinds).flatMap((list) => outputs[list].map((o) => [kinds[list], o]))) {
    for (const file of Object.values(o.assets)) add(file);
    const output = { type: 'function', kind, run: add(o.filePath) };
    const pathname = kind === 'pages' ? pagePath(o.pathname) : o.pathname;
    byId.set(o.id, { ...output, pathname });
    // The worker knows from its headers that a request wants RSC data.
    if (isData(o)) continue;
    // Every address of the Pages Router has a locale, also when the client gave none. The build gives API
    // routes none, and names every page once more without.
    if (kind === 'pagesApi' && locales.length > 0) for (const locale of locales) result[withLocale(pathname, locale)] = output;
    else if (kind !== 'pages' || locales.length === 0 || localeOf(pathname)) result[pathname] = output;
  }
  // The old `static` folder still works, and its files come first (`filesystem.ts`).
  const publicFiles = [['public', ''], ['static', '/static']].flatMap(([dir, at]) => walk(join(projectDir, dir)).map((file) => [join(projectDir, dir, file), `${at}/${file}`]));
  for (const [path, file] of publicFiles) {
    result[encodePath(config.basePath + file)] = { type: 'static', file: add(path, { follow: true }), contentType: contentType(path), immutable: false };
  }
  const prerenders = JSON.parse(readFileSync(join(distDir, 'prerender-manifest.json'), 'utf8'));
  const previewId = prerenders.preview.previewModeId;
  const etagOf = (file) => generateETag(readFileSync(file, 'utf8'));
  /** What the server compares after a restart: a worker can write both again. */
  const hashesOf = (file) => {
    const meta = file.replace(/\.[^./]+$/, '.meta');
    return { hash: etagOf(file), ...(existsSync(meta) && { metaHash: etagOf(meta) }) };
  };
  /** Where `next start` looks first for a page that said "not found" during the build: the build gives it the file of the 404 page. */
  const newerOf = (o, parent) => {
    const isPageData = o.pathname.startsWith(`${config.basePath}/_next/data/`);
    const path = isPageData ? o.pathname.slice(`${config.basePath}/_next/data/${ctx.buildId}`.length).replace(/\.json$/, '') : o.pathname.slice(config.basePath.length);
    const route = path === '/index' || path === '' ? '/' : path;
    if (parent.kind !== 'pages' || !prerenders.notFoundRoutes.includes(route)) return {};
    const key = getRouteCacheKey(route, { kind: 'PAGES', sourceRoute: withoutLocale(parent.pathname).slice(config.basePath.length) || '/' });
    return { newer: posix(relative(repoRoot, join(distDir, 'server', `${key}${isPageData ? '.json' : '.html'}`))) };
  };
  const pageEtag = (file) => (config.generateEtags === false ? undefined : etagOf(file));
  const readJson = (file) => JSON.parse(readFileSync(file, 'utf8'));
  // The error page of the app itself. The build also makes one for apps without it, which
  // `next start` never uses.
  const pagesManifest = existsSync(join(distDir, 'server/pages-manifest.json')) ? readJson(join(distDir, 'server/pages-manifest.json')) : {};
  // An app without a pages folder has only error pages in it, which are not its own.
  const hasPages = '/_error' in pagesManifest || '/_app' in pagesManifest;
  const ownErrorPage = hasPages && ('/500' in pagesManifest || locales.some((locale) => `/${locale}/500` in pagesManifest));
  const errorPath = `${config.basePath}/500`;
  // The app folder can have a page or a handler at `/404` or `/500`. Without a pages folder, everything
  // else there is the page for "not found", also when a dynamic route has such a path. With one, the
  // file that the build made for `/404` wins there.
  const statusPaths = ['/404', '/500'].map((path) => config.basePath + path);
  const ownStatus = [...outputs.appPages, ...outputs.appRoutes].map((o) => o.pathname).filter((path) => statusPaths.includes(path));
  const file404 = pagesManifest['/404']?.endsWith('.html') && join(distDir, 'server', pagesManifest['/404']);
  const isHidden = (pathname) => statusPaths.some((path, i) => !ownStatus.includes(path) && (!hasPages || (i === 0 && file404)) && (pathname === path || pathname === `${path}.rsc` || pathname.startsWith(`${path}.segments/`)));
  // A page without data: `next start` sends it as a page, not as a file.
  const pageOf = (file, status) => ({ type: 'prerender', kind: 'pages', readOnly: true, bypassFor: [], page: { file: add(file), status, headers: { 'content-type': ['text/html; charset=utf-8'] }, etag: pageEtag(file) } });
  // The page for 404 as a file, one for each language. The build does not name it when a dynamic route has
  // the path too. Next to an app folder it is a copy of the page there, also when the app has `pages/404`.
  const files404 = new Set();
  for (const locale of locales.length > 0 ? locales : [undefined]) {
    const file = pagesManifest[locale ? `/${locale}/404` : '/404'];
    const at = withLocale(statusPaths[0], locale);
    if (!hasPages || !file?.endsWith('.html') || ownStatus.includes(at)) continue;
    result[at] = pageOf(join(distDir, 'server', file), 404);
    files404.add(at);
  }
  for (const o of outputs.staticFiles) {
    if (isData(o)) continue; // Says to a host that a page of the Pages Router has no RSC data.
    if (ownStatus.includes(o.pathname)) continue;
    if (o.pathname === errorPath && !ownErrorPage) continue;
    if (/\.html$/.test(o.filePath) && !o.pathname.startsWith(`${config.basePath}/_next/`)) {
      const status = { [`${config.basePath}/404`]: 404, [errorPath]: 500 }[withoutLocale(o.pathname)] ?? 200;
      result[pagePath(o.pathname)] = pageOf(o.filePath, status);
    } else if (o.filePath.endsWith('.body') && existsSync(o.filePath.replace(/body$/, 'meta'))) {
      // A file of the app folder, such as favicon.ico: `next start` sends it from its cache, as the
      // answer of a route handler. A real file never changes, so its cache tags mean nothing.
      const { status = 200, headers } = readJson(o.filePath.replace(/body$/, 'meta'));
      const kept = Object.entries(headers).filter(([k]) => k !== 'x-next-cache-tags').map(([k, v]) => [k, [v].flat()]);
      const page = { file: add(o.filePath), status, headers: { ...Object.fromEntries(kept), vary: [routing.rsc.varyHeader], 'x-nextjs-cache': ['HIT'] } };
      const source = join(distDir, 'server/app', `${o.pathname.slice(config.basePath.length)}/route.js`);
      // Code can make it, as robots.js does, and then it can change. The build gives its handler no
      // output, also when it is only a file.
      const generated = !config.cacheHandler && existsSync(`${source}.nft.json`);
      if (generated) {
        for (const file of readJson(`${source}.nft.json`).files) add(resolve(dirname(source), file));
        page.headers['x-next-cache-tags'] = [headers['x-next-cache-tags']].flat();
        Object.assign(page, hashesOf(o.filePath));
        page.bypassToken = previewId;
      }
      result[o.pathname] = { type: 'prerender', kind: 'appRoute', ...(generated && { run: add(source) }), readOnly: true, bypassFor: [], page };
    } else {
      // The name of a service worker has no hash (`server/lib/router-server.ts`).
      const isWorker = o.pathname.startsWith(`${config.basePath}/_next/static/service-worker/`);
      const immutable = !isWorker && o.pathname.startsWith(`${config.basePath}/_next/static/`);
      const headers = { 'cache-control': ['public, max-age=0, must-revalidate'], 'service-worker-allowed': [config.basePath || '/'] };
      result[o.pathname] = { type: 'static', file: add(o.filePath), contentType: contentType(o.filePath), immutable, ...(isWorker && { headers }) };
    }
  }
  const errorStatus = (pathname) => {
    const page = /^(.*)\.rsc$/.exec(pathname)?.[1];
    const status = outputs.prerenders.find((p) => p.pathname === page)?.fallback?.initialStatus;
    return status >= 400 && status;
  };
  for (const o of outputs.prerenders) {
    const f = o.fallback;
    const known = byId.get(o.parentOutputId);
    // The build names the function of all locales.
    const parent = known?.kind === 'pages' ? { ...known, pathname: withLocale(known.pathname, localeOf(o.pathname)) } : known;
    if (parent === undefined) throw new Error(`next-rs: the prerender ${o.pathname} has no function ${o.parentOutputId}`);
    if (files404.has(o.pathname)) continue;
    if (files404.has(parent.pathname)) {
      // Its data: `next start` has only the file, and sends it with 200 when there are no languages.
      const page = result[parent.pathname];
      result[o.pathname] = locales.length > 0 ? page : { ...page, page: { ...page.page, status: 200 } };
      continue;
    }
    if ((isDynamic(parent.pathname) || (hasPages && outputs.appPages.length > 0)) && isHidden(o.pathname)) continue;
    const file = f?.filePath && existsSync(f.filePath) ? f.filePath : undefined;
    // Complete, so the server can send it. Without a timer, a page can still become too old to show (`cacheLife`).
    const expires = f?.initialExpiration < 31_536_000;
    const isComplete = Boolean(file) && !f.postponedState && !isDynamic(o.pathname);
    // With a timer only as long as it is new: then Next.js makes the next version, and sends that from its own cache.
    // The pages for errors have rules of their own, and `cacheLife` has more than one time.
    const isError = ['/404', '/500', '/_error', '/_not-found'].includes(withoutLocale(parent.pathname).slice(config.basePath.length));
    const revalidate = isComplete && f.initialRevalidate > 0 && !config.cacheComponents && !isError ? f.initialRevalidate : undefined;
    const isStatic = isComplete && ((f.initialRevalidate === false && !expires) || revalidate !== undefined);
    const headers = Object.fromEntries(Object.entries(f?.initialHeaders ?? {}).map(([k, v]) => [k, [v].flat()]));
    if (parent.kind === 'pages') {
      // The build adds the headers of the App Router to every prerender.
      delete headers.vary;
      // `next start` names the route only when it has parameters.
      if (o.pathname.startsWith(dataPrefix) && isDynamic(parent.pathname)) {
        headers['x-nextjs-matched-path'] = [parent.pathname.slice(config.basePath.length)];
      }
    }
    // For apps with Cache Components the build says `no-store` here, for hosts that render the rest of
    // the page. `next start` sends the time of the cache entry.
    if (isStatic && parent.kind === 'appPage' && o.pathname.endsWith('.rsc')) delete headers['cache-control'];
    // Next.js does not send it with a part of a page.
    if (o.pathname.endsWith('.segment.rsc')) delete headers['x-nextjs-stale-time'];
    // The client router compares it with its own, and loads the page again after a deploy (`pages-handler`,
    // `app-page-runtime`).
    const isPageData = o.pathname.startsWith(dataPrefix) && !/^\/(_error|500)$/.test(withoutLocale(parent.pathname).slice(config.basePath.length));
    if (config.deploymentId && (isPageData || (parent.kind === 'appPage' && o.pathname.endsWith('.rsc')))) headers['x-nextjs-deployment-id'] = [config.deploymentId];
    // No cache keeps a page for errors (`pages-handler`).
    if (parent.kind === 'pages' && ['/404', '/500'].includes(withoutLocale(parent.pathname).slice(config.basePath.length))) headers['cache-control'] = [NO_STORE];
    // A route handler can have one of its own (`app-route`).
    if (revalidate !== undefined && !(parent.kind === 'appRoute' && headers['cache-control'])) {
      // `getCacheControlHeader` (server/lib/cache-control.ts).
      const { initialExpiration: expire = config.expireTime } = f;
      headers['cache-control'] = [`s-maxage=${revalidate}${revalidate < expire ? `, stale-while-revalidate=${expire - revalidate}` : ''}`];
    }
    // The data of a page that says "not found" has its status; a redirect is part of the data
    // (`app-page-runtime`). With Cache Components the data always has 200.
    const status = f?.initialStatus ?? (parent.kind === 'appPage' && !config.cacheComponents && o.config.renderingMode !== 'PARTIALLY_STATIC' && errorStatus(o.pathname));
    const route = o.pathname.startsWith(dataPrefix) ? `${dataPrefix}${ctx.buildId}${parent.pathname.slice(config.basePath.length)}.json` : parent.pathname;
    const pathname = o.pathname.startsWith(dataPrefix) ? pagePath(o.pathname) : o.pathname;
    // The name does not tell: `/[id]` can be a path with the parameter "[id]", and `/en/[id]` is the
    // shell of `/[lang]/[id]` for one language.
    const isPath = isDynamic(parent.pathname) && pathname !== route;
    (isData(o) ? data : result)[pathname] = {
      type: 'prerender',
      kind: parent.kind,
      ...(isPath && !isData(o) && { route }),
      run: parent.run,
      // `base-server.ts` answers 405 to other methods, except for the pages of a dynamic App Router
      // route: it looks up their pattern, which is not a prerendered path.
      readOnly: parent.kind === 'pages' || !isDynamic(parent.pathname),
      bypassFor: o.config.bypassFor ?? [],
      // With a cache handler of its own the app may share its cache with others, and only the handler
      // knows when an entry is old.
      ...(isStatic && !config.cacheHandler && {
        page: {
          file: add(file),
          status: status || 200,
          headers,
          // Next.js sends no ETag with RSC data and with the answer of a route handler.
          ...(parent.kind !== 'appRoute' && /^(text\/html|application\/json)/.test(headers['content-type']?.[0]) && { etag: pageEtag(file) }),
          ...hashesOf(file),
          ...newerOf(o, parent),
          revalidate,
          bypassToken: o.config.bypassToken,
        },
      }),
    };
  }
  // The output for "not found". An App Router app has a function for it, and `/404` is its prerender
  // only when the build could make one.
  const prerendered = prerenders.routes;
  const ofDefault = (path) => withLocale(config.basePath + path, config.i18n?.defaultLocale);
  const [appNotFound, page404, error] = [`${config.basePath}/_not-found`, ofDefault('/404'), ofDefault('/_error')];
  // A path `/404` of a dynamic page is not the page for it.
  let notFound = result[appNotFound] ?? (result[page404]?.route ? undefined : result[page404]) ?? result[error];
  // With a timer, or a cache handler of the app, the handler has to look at it.
  if (result[appNotFound] && !config.cacheHandler && !ownStatus.includes(page404) && prerendered['/_not-found']?.initialRevalidateSeconds === false && result[page404]?.page) {
    let headers = result[page404].page.headers;
    const page = { ...result[page404].page };
    // `/404` is a copy of it, which no worker writes again.
    const cache = join(distDir, 'server/route-cache');
    const file = join(cache, walk(cache).find((path) => path.endsWith('/_not-found.html')) ?? '');
    if (file.endsWith('.html')) {
      const own = Object.entries(readJson(file.replace(/html$/, 'meta')).headers).map(([k, v]) => [k, [v].flat()]);
      headers = { ...headers, ...Object.fromEntries(own) };
      Object.assign(page, { file: add(file), etag: pageEtag(file), ...hashesOf(file), bypassToken: previewId });
    }
    page.headers = { ...headers, vary: [routing.rsc.varyHeader], 'x-nextjs-prerender': ['1'] };
    notFound = { ...notFound, type: 'prerender', readOnly: true, bypassFor: [], page };
  }
  // Only the Pages Router has a page for thrown errors. One of the app folder is a page as any other,
  // which a cache may keep.
  const ownErrorOf = (locale) => {
    const page = result[withLocale(errorPath, locale)];
    if (page?.kind !== 'pages' || !ownErrorPage) return undefined;
    // `next start` has no data for this page: it sends the page.
    const errorData = `${dataPrefix}${ctx.buildId}${locale ? `/${locale}` : ''}/500.json`;
    if (result[errorData]) result[errorData] = { ...page, ...(page.page && { page: { ...page.page, status: 500 } }) };
    return page;
  };
  const ownError = ownErrorOf(config.i18n?.defaultLocale);
  // The pages for errors in each language. The one for "not found" of the app folder has none.
  const byLocale = Object.fromEntries(locales.map((locale) => [locale, {
    notFound: result[appNotFound] ? undefined : result[withLocale(statusPaths[0], locale)] ?? result[withLocale(`${config.basePath}/_error`, locale)],
    ownError: ownErrorOf(locale),
  }]));
  // Without a pages folder both addresses show it.
  if (result[appNotFound] && !hasPages) for (const at of [page404, errorPath]) if (!ownStatus.includes(at)) result[at] = notFound;
  if (!notFound) throw new Error('next-rs: the app has no routes');
  if (usesOptimizer(config)) result[`${config.basePath}/_next/image`] = { type: 'image' };
  // The caches that the build filled. Without them the first request for a page with a timer renders
  // it again, and values that the build cached are lost (`file-system-cache.ts`).
  for (const cache of ['server/route-cache', 'cache/fetch-cache']) {
    for (const file of walk(join(distDir, cache))) add(join(distDir, cache, file));
  }
  // As `output: 'standalone'` does: the environment files, without the `.local` ones.
  for (const name of ['.env', '.env.production']) {
    const file = join(projectDir, name);
    if (existsSync(file) && !statSync(file).isDirectory()) add(file, { follow: true });
  }
  for (const name of ['.env.local', '.env.production.local']) {
    if (existsSync(join(projectDir, name))) console.warn(`next-rs: ${name} is not part of the output, because it is for this machine only. Set its variables where the server runs.`);
  }
  const env = next.resolve('@next/env', { paths: [dirname(realpathSync(next.resolve('next/package.json')))] });
  // The worker runs in it, and with a `distDir` outside of the project it can have no files.
  mkdirSync(join(out, 'files', relative(repoRoot, projectDir)), { recursive: true });
  mkdirSync(join(out, 'env'), { recursive: true });
  cpSync(realpathSync(env), join(out, 'env/index.cjs'));

  // For the extra `redis`, which somebody can turn on later (`shareCache` in packages/worker/next-internals.mjs).
  for (const entry of ['next/dist/server/lib/incremental-cache/file-system-cache.js', 'next/dist/server/lib/cache-handlers/default.js', 'next/dist/server/lib/route-cache-key.js', 'next/dist/shared/lib/i18n/normalize-locale-path.js']) {
    for (const file of await traced(next, entry, repoRoot)) add(file);
  }
  // For the cache of API routes, whose files do not give their module (`apiCache` there).
  if (outputs.pagesApi?.length) for (const file of await traced(next, 'next/dist/server/route-modules/route-module.js', repoRoot)) add(file);
  if (outputs.middleware) {
    const entries = ['next/dist/server/web/utils.js', ...(outputs.middleware.runtime === 'edge' ? ['next/dist/server/web/sandbox/index.js'] : [])];
    for (const entry of entries) for (const file of await traced(next, entry, repoRoot)) add(file);
  }

  const written = readJson(join(distDir, 'routes-manifest.json'));
  const manifest = {
    schemaVersion: SCHEMA_VERSION,
    nextVersion: ctx.nextVersion,
    buildId: ctx.buildId,
    // For the worker: the pages of the build are not newer than this, whatever the times of their files say.
    builtAt: Date.now(),
    maxMemoryCacheSize: config.cacheMaxMemorySize,
    // The values of `fetch` and `unstable_cache` that the build made. The limit of the disk does not count them.
    values: walk(join(distDir, 'cache/fetch-cache')).map((path) => basename(path)),
    ownCache: Boolean(config.cacheHandler) || Object.values(config.cacheHandlers ?? {}).some(Boolean),
    basePath: config.basePath,
    trailingSlash: Boolean(config.trailingSlash),
    skipsUrlNormalize: Boolean(config.skipProxyUrlNormalize),
    paramOrigins: config.experimental?.clientParamParsingOrigins ?? [],
    hidesPages: config.useFileSystemPublicRoutes === false,
    projectDir: posix(relative(repoRoot, projectDir)),
    distDir: posix(relative(projectDir, distDir)),
    i18n: config.i18n ? { locales, defaultLocale: config.i18n.defaultLocale, detection: config.i18n.localeDetection !== false, assetPrefix: config.assetPrefix?.startsWith('/') ? assetPath(config.assetPrefix) : '', domains: config.i18n.domains ?? [] } : undefined,
    byLocale: config.i18n ? byLocale : undefined,
    compress: config.compress !== false,
    poweredByHeader: config.poweredByHeader !== false,
    // experimental.validateRSCRequestHeaders, on by default.
    validateRsc: config.experimental?.validateRSCRequestHeaders !== false,
    notFound,
    // For the worker, when a page throws: `_error`, and the app's own page for 500.
    error: { run: result[error]?.run, own: ownError },
    // Its path only: a request never has the host of a CDN.
    assetPrefix: assetPath(config.assetPrefix),
    etags: config.generateEtags !== false,
    images: usesOptimizer(config) ? imageSettings(config, readJson(join(distDir, 'images-manifest.json')).images) : undefined,
    previewId,
    // `proxyRequest` in server/lib/router-utils/proxy-request.ts: with `null` there is no limit.
    proxyTimeout: config.experimental?.proxyTimeout === null ? undefined : config.experimental?.proxyTimeout || 30_000,
    middleware: middlewareOf(ctx, { add }),
    routing: routingRules(routing, written.rewrites, {
      redirects: written.redirects,
      headers: written.headers,
      basePath: config.basePath,
      caseSensitive: Boolean(config.experimental?.caseSensitiveRoutes),
      i18n: config.i18n,
      convert: next('next/dist/compiled/@vercel/routing-utils/superstatic'),
      appRoutes: [...outputs.appPages, ...outputs.appRoutes].map((o) => o.pathname.slice(config.basePath.length)),
    }),
    outputs: result,
    data,
  };
  writeFileSync(join(out, 'next-rs-manifest.json'), `${JSON.stringify(manifest, null, 1)}\n`);
}

export default {
  name: 'next-rs',
  async onBuildComplete(ctx) {
    const out = resolve(process.env.NEXT_RS_OUT ?? join(ctx.projectDir, '.next-rs'));
    // Only what this adapter writes; the directory may hold other files of `next-rs build`. And what the app revalidated
    // since the last build (`tags.rs`): all pages are new now.
    for (const name of ['files', 'env', 'next-rs-manifest.json', 'cache/revalidated']) rmSync(join(out, name), { recursive: true, force: true });
    const refused = unsupported(ctx);
    if (refused.length > 0) {
      throw new Error(`next-rs cannot run this app:\n${refused.map((r) => `  - ${r}`).join('\n')}`);
    }
    mkdirSync(out, { recursive: true });
    await write(ctx, out);
    if (usesOptimizer(ctx.config) && ctx.config.images.customCacheHandler && ctx.config.cacheHandler) {
      console.warn('next-rs: images.customCacheHandler has no effect: the server keeps optimized images on its own disk.');
    }
  },
};
