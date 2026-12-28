// `i18n` of next.config against `next start`: locales in the address, domains, detection, rules and middleware.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { after, describe, test } from 'node:test';
import { compare, methods } from './compare.mjs';
import { build, cleanup, cpuTime, fetchRaw, nextRs, nextStart, skip } from './harness.mjs';

after(cleanup);

const FIXTURE = 'fixtures/apps/i18n';
/** `NextURL` names this computer so, and then `next start` knows itself (middleware.test.mjs). */
const hostname = 'localhost';
/** `next start` reads next.config again. */
const serve = (app, env) => Promise.all([nextStart(app, { hostname, env }), nextRs(app, { hostname })]);
/**
 * Compares the first visit of each page that the build did not make. Several addresses lead to one page, so
 * with all of them at once it would be luck which one is the first.
 */
const firstVisits = async (t, dir, servers, base = '', slash = '') => {
  const names = ['en', 'fr', 'nl-NL', 'nl', 'de'];
  const visit = (page, data) => names.map((name) => (data ? `${base}/_next/data/BUILD/${name}${page}.json` : `${base}/${name}${page}${slash}`));
  await compare(t, dir, servers, get(visit('/fb/x', false)));
  await compare(t, dir, servers, get(['/fb/x', '/post/new', '/post/none', '/post/deux%20%C3%A9'].flatMap((page) => visit(page, true))));
};
const get = (paths, headers) => paths.map((path) => ['GET', path, headers]);
const write = (files) => (dir) => {
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, file)), { recursive: true });
    writeFileSync(join(dir, file), text);
  }
};

const pages = ['', '/about', '/live?a=1&b=2', '/timed', '/post/one', '/post/plain', '/post/new', '/post/none', '/post/deux%20%C3%A9', '/only/a', '/only/b', '/only/c', '/fb/x', '/any', '/any/a/b?x=1', '/index/about', '/nope', '/404', '/500', '/_error', '/live?gone=1', '/live?move=/about', '/live?boom=1'];
const locales = ['', '/en', '/fr', '/nl-NL', '/nl', '/de', '/FR', '/nl-nl'];
const everywhere = locales.flatMap((locale) => pages.map((page) => `${locale}${page}` || '/').map((path) => path.replace(/^\?/, '/?')));
const rules = ['/first', '/rest/hello', '/rest/7?a=1', '/rest/nope', '/seen/one', '/to-live?q=1', '/raw/one', '/xx/raw/one', '/plain', '/file', '/hello?a=1', '/late/a/b', '/shop/acme', '/shop/acme?tenant=other', '/shop/acme/a', '/old', '/old/7?a=1', '/vieux', '/out'];
const ruled = ['', '/en', '/fr', '/nl-NL', '/nl', '/DE'].flatMap((locale) => rules.map((rule) => locale + rule));
const others = [
  '/x.txt', '/en/x.txt', '/EN/x.txt', '/fr/x.txt', '/de/x.txt', '/fr/y.txt', '/y.txt', '/en/fr/y.txt', '/nl/z.txt', '/api/hello', '/en/api/hello', '/fr/api/hello', '/api/7?a=1', '/fr/api/7', '/en/_next/static/nope.js', '/_next/static/nope.js', '/fr/_next/static/nope.js', '/_next/nope', '/_next/image', '/en/_next/image', '/fr/_next/image', '/de/_next/image',
  '/about/', '/en/about/', '/fr/about/', '/fr/', '/en/', '/?a=1', '/fr?a=1', '/index', '/en/index', '/fr/index', '/en/fr', '/en/en/about', '/xx/about', '/%66r/about', '/f%72', '//about', '/fr//about', '/enx', '/en-US', '/fr/about?nextInternalLocale=de', '/live?nextInternalLocale=de&__nextLocale=nl',
];
const data = ['', '/en', '/fr', '/nl-NL', '/FR', '/xx'].flatMap((locale) => ['/index', '', '/live', '/about', '/timed', '/post/one', '/post/new', '/post/none', '/only/a', '/only/b', '/only/c', '/fb/x', '/any/a/b', '/nope', '/404'].map((page) => `${locale}${page}`)).filter(Boolean).map((page) => `/_next/data/BUILD${page}.json`);

const hosts = [
  ...['site.fr', 'SITE.FR:80', 'site.nl', 'other.test'].flatMap((host) => [
    '/', '/fr', '/en', '/nl', '/nl-NL', '/about', '/fr/about', '/nl-NL/about', '/live?a=1', '/post/one', '/old', '/old/7', '/x.txt', '/fr/x.txt', '/nl-NL/x.txt', '/api/hello', '/nope', '/first', '/hello', '/_next/data/BUILD/live.json', '/_next/data/BUILD/fr/live.json',
  ].map((path) => ['GET', path, { host }])),
];
const languages = ['fr', 'fr-FR,fr;q=0.9,en;q=0.5', 'nl', 'nl-BE', 'nl-NL', 'NL-nl', 'nl;q=.5,de;q=0.6', 'nl;q=5e-1x,de;q=0.4', 'nl;q=0.5.6,de;q=0.55', 'nl;q=x,de;q=0.9', 'nl;q=+0.3e,de;q=0.2', 'nl;q=-0,de;q=0.1', 'nl;q=1.,de', 'de;q=0.5, fr;q=0.7', 'xx', '*', 'xx, *;q=0.1', 'en-GB,en', 'fr;q=0', 'fr;q=2, de', ';', 'fr;x=1', 'fr;q=1;a=1', '', ',fr'];
const detected = [
  ...languages.flatMap((language) => [undefined, 'site.fr', 'site.nl'].map((host) => ['GET', '/', { 'accept-language': language, ...(host && { host }) }])),
  ...['/?a=1&b=%20', '/index', '/en', '/fr', '/de?a=1', '/about', '/_next/data/BUILD/en.json'].map((path) => ['GET', path, { 'accept-language': 'nl' }]),
  ...['NEXT_LOCALE=fr', 'NEXT_LOCALE=FR', 'NEXT_LOCALE=xx', 'NEXT_LOCALE=', 'a=1; NEXT_LOCALE=nl-NL', 'NEXT_LOCALE=en'].flatMap((cookie) => [
    ['GET', '/', { cookie }], ['GET', '/', { cookie, 'accept-language': 'de' }], ['GET', '/', { cookie, host: 'site.fr' }], ['GET', '/about', { cookie }],
  ]),
  ['POST', '/', { 'accept-language': 'fr' }], ['HEAD', '/', { 'accept-language': 'fr' }],
];

const app = {
  'app/layout.jsx': 'export default ({ children }) => <html><body>{children}</body></html>;',
  'app/still/page.jsx': 'export default () => <p>still</p>;',
  'app/modern/[id]/page.jsx': 'export default async ({ params }) => <p>modern {(await params).id}</p>;',
  'app/[lang]/deep/page.jsx': 'export default async ({ params }) => <p>deep {(await params).lang}</p>;',
  // The pages folder has `/fr/live` too. Both servers must choose the same page.
  'app/[lang]/live/page.jsx': 'export default async ({ params }) => <p>app live {(await params).lang}</p>;',
  'app/api/new/route.js': 'export const GET = (request) => Response.json({ path: new URL(request.url).pathname });',
};
const proxy = `import { NextResponse } from 'next/server';
export default (request) => {
  const { nextUrl } = request;
  const { pathname, locale, defaultLocale, domainLocale, search } = nextUrl;
  const seen = JSON.stringify({ url: request.url.replace(/:\\d+/, ''), pathname, locale, defaultLocale, domainLocale, search });
  const headers = { 'x-seen': seen };
  const to = (path) => new URL(path, request.url);
  if (pathname === '/mw/json') return NextResponse.json(JSON.parse(seen));
  if (pathname === '/mw/about') return NextResponse.rewrite(to('/about'), { headers });
  if (pathname === '/mw/fr') return NextResponse.rewrite(to('/fr/about'), { headers });
  if (pathname === '/mw/still') return NextResponse.rewrite(to('/still'), { headers });
  if (pathname === '/mw/go') return NextResponse.redirect(to('/about'), { headers });
  if (pathname === '/mw/clone') {
    nextUrl.pathname = '/live';
    nextUrl.locale = 'de';
    return nextUrl.searchParams.has('go') ? NextResponse.redirect(nextUrl) : NextResponse.rewrite(nextUrl, { headers });
  }
  return NextResponse.next({ headers });
};
export const config = { matcher: ['/', '/about', '/live', '/post/:id', '/mw/:path*', '/nope', { source: '/fr/timed', locale: false }] };
`;

describe('i18n', { concurrency: 3 }, () => {
  test('RTE-6 locales in the address, and on their domains', { skip, concurrency: 8 }, async (t) => {
    const dir = await build(FIXTURE);
    const servers = await serve(dir);
    await firstVisits(t, dir, servers);
    const chunk = readdirSync(join(dir, '.next/static/chunks')).find((name) => name.endsWith('.js'));
    const chunks = ['', '/en', '/fr', '/de'].map((locale) => `${locale}/_next/static/chunks/${chunk}`);
    await compare(t, dir, servers, [
      ...get([...everywhere, ...ruled, ...others, ...chunks, ...data]), ...hosts, ...detected,
      ...methods(['/about', '/fr/live', '/nope', '/fr/nope', '/fr/404', '/fr/x.txt', '/x.txt']),
      ...get(['/', '/en', '/fr', '/about', '/fr/about', '/fr/timed', '/live', '/fr/post/one', '/nope', '/_next/data/BUILD/en/about.json', '/_next/data/BUILD/fr/timed.json'], { 'x-middleware-prefetch': '1' }),
    ]);
    // Each of them took seconds, and is as long as headers may be.
    for (const language of ['fr;q=' + '+'.repeat(15_000), 'fr;q=1' + '0'.repeat(15_000), 'fr;q=' + '.'.repeat(15_000), '*,'.repeat(7000) + 'en;q=0,fr;q=0,nl-NL;q=0,nl;q=0,de;q=0', 'a,'.repeat(7000) + 'fr']) {
      const headers = { 'accept-language': language };
      await compare(t, dir, servers, get(['/'], headers));
      let took = Infinity;
      for (let i = 0; i < 5 && took >= 1000; i += 1) {
        const cpu = cpuTime(servers[1].child.pid);
        const start = performance.now();
        await fetchRaw(servers[1], '/', { headers });
        // On a busy machine it waits for a free core most of the time.
        took = Math.min(took, performance.now() - start, cpuTime(servers[1].child.pid) - cpu);
      }
      assert.ok(took < 1000, `SEC-8 ${language.slice(0, 20)} took ${took} ms`);
    }
  });

  for (const env of [{ ASSETS: '/cdn' }, { ASSETS: '/cdn', BASE: '/base' }, { ASSETS: 'https://cdn.test/files' }]) {
    test(`RTE-6 the files of a page with assetPrefix, ${Object.values(env)}`, { skip, concurrency: 8 }, async (t) => {
      const dir = await build(FIXTURE, { env });
      const servers = await serve(dir, env);
      const base = env.BASE ?? '';
      const { body } = await fetchRaw(servers[1], `${base}/about`);
      const files = [...new Set([...body.matchAll(/(?:src|href)="([^"]*\/_next\/static\/[^"]+)"/g)].map(([, url]) => new URL(url, 'http://n').pathname))];
      assert.ok(files.length > 3, body);
      // With a URL the files are on the other host, and `next start` does not find them here either.
      if (env.ASSETS.startsWith('/')) for (const file of files) assert.equal((await fetchRaw(servers[1], file)).status, 200, file);
      // Reviewed difference: this 404 is in the language of the address, and in the default one in `next start`.
      assert.equal((await fetchRaw(servers[1], `${env.ASSETS.replace(/^https.*test/, '')}/fr/about`)).status, 404);
      const prefix = new URL(env.ASSETS, 'http://n').pathname;
      await compare(t, dir, servers, get([
        ...files, `/en${files[0]}`, `/fr${files[0]}`, `${base}/_next/static/nope.js`, ...['/_next/static/nope.js', '', '/', '/about', '/nope', '/_next/data/BUILD/fr/about.json'].map((path) => prefix + path),
        ...['/about', '/fr/live', '/x.txt', '/shop/acme'].map((path) => base + path),
      ]));
    });
  }

  test('RTE-6 CAC-1 res.revalidate() names a page with or without its locale', { skip }, async (t) => {
    const dir = await build(FIXTURE);
    const servers = await serve(dir);
    for (const path of ['/post/one', '/fr/post/one', '/timed', '/de/timed', '/', '/fr', '/nope', '/fr/post/none']) {
      const answers = await Promise.all(servers.map((server) => fetchRaw(server, `/api/again?path=${path}`)));
      assert.deepEqual([answers[1].status, answers[1].body], [answers[0].status, answers[0].body], path);
      await t.test(`after ${path}`, { concurrency: 8 }, (t) => compare(t, dir, servers, get(['/post/one', '/fr/post/one', '/timed', '/de/timed', '/en', '/fr', '/nope', '/fr/nope'])));
    }
  });

  test('RTE-6 with a base path and slashes at the end', { skip, concurrency: 8 }, async (t) => {
    const env = { BASE: '/base', SLASH: '1' };
    const dir = await build(FIXTURE, { env });
    const servers = await serve(dir, env);
    await firstVisits(t, dir, servers, '/base', '/');
    const buildId = readFileSync(join(dir, '.next/BUILD_ID'), 'utf8');
    assert.equal((await fetchRaw(servers[1], `/base/_next/data/${buildId}/fr/only/c.json`)).status, 404);
    const all = [...pages, ...rules, '/x.txt', '/api/hello', '/fr/y.txt'];
    const slashed = (path) => path.replace(/(\?.*)?$/, (query) => `/${query}`).replace(/\/$|\/(?=\?)/, '/');
    // Reviewed difference: where a page has no such path, `next start` begins again without the locale and the
    // base path, and redirects data to an address outside of the app.
    const isLost = (path) => /\/(en|fr|FR|nl-NL)\/only\/\w\.json$/.test(path) && !/en\/only\/a|fr\/only\/b/i.test(path);
    const paths = ['', '/en', '/fr', '/nl-NL', '/FR'].flatMap((locale) => all.flatMap((path) => [`/base${locale}${path}`, `/base${locale}${slashed(path)}`]));
    await compare(t, dir, servers, [
      ...get([...new Set(paths), '/', '/fr', '/about', '/fr/base/about/', ...data.filter((path) => !isLost(path)).map((path) => `/base${path}`)]),
      ...detected.map(([method, path, headers]) => [method, path === '/' ? '/base/' : `/base${path}`, headers]), ['GET', '/base', { 'accept-language': 'fr' }], ['GET', '/', { 'accept-language': 'fr' }],
    ]);
  });

  test('RTE-6 without detection, and next to an app folder', { skip, concurrency: 8 }, async (t) => {
    const env = { DETECT: '0' };
    const dir = await build(FIXTURE, { env, prepare: write(app) });
    const servers = await serve(dir, env);
    await firstVisits(t, dir, servers);
    const own = ['/still', '/modern/7', '/deep', '/api/new', '/xx/deep'];
    await compare(t, dir, servers, [
      ...detected,
      ...get(['', '/en', '/fr', '/nl-NL', '/FR'].flatMap((locale) => [...own, '/about', '/live', '/post/one', '/nope', '/404', '/500', '/_error', '/api/hello', '/live?gone=1', '/live?boom=1'].map((path) => locale + path))),
      ...get(data),
      ...own.map((path) => ['GET', path, { host: 'site.fr' }]),
      ...get(own.flatMap((path) => [path, `/fr${path}`, `/en${path}`]), { rsc: '1' }),
    ]);
  });

  test('RTE-6 middleware sees locales behind a base path', { skip, concurrency: 8 }, async (t) => {
    const env = { BASE: '/base', SLASH: '1' };
    const dir = await build(FIXTURE, { env, prepare: write({ 'proxy.js': proxy }) });
    const servers = await serve(dir, env);
    await firstVisits(t, dir, servers, '/base', '/');
    const paths = ['/', '/about/', '/live/?a=1', '/post/one/', '/mw/json/', '/mw/about/', '/mw/go/', '/mw/clone/?a=1', '/mw/clone/?go', '/nope/', '/about'];
    await compare(t, dir, servers, get([
      ...['', '/en', '/fr', '/nl-NL', '/FR'].flatMap((locale) => paths.map((path) => `/base${locale}${path}`)),
      ...data.filter((path) => !/only/.test(path)).map((path) => `/base${path}`), '/base', '/about/',
    ]));
  });

  // `useFileSystemPublicRoutes: false`: only a rewrite of next.config leads to a page.
  for (const env of [{ HIDE: '1' }, { HIDE: '1', PLAIN: '1' }, { HIDE: '1', PLAIN: '1', BASE: '/base', SLASH: '1' }]) {
    test(`RTE-6 pages without an address of their own, ${Object.keys(env)}`, { skip, concurrency: 8 }, async (t) => {
      const more = { ...app, 'app/icon.svg': '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>', 'proxy.js': proxy };
      // A language in the address needs `locale: false` rules, which only `i18n` has.
      const config = env.PLAIN && { 'next.config.mjs': readFileSync(join(FIXTURE, 'next.config.mjs'), 'utf8').replaceAll(', locale: false', '') };
      const dir = await build(FIXTURE, { env, prepare: write({ ...more, ...config }) });
      const servers = await serve(dir, env);
      const shown = (await fetchRaw(servers[1], env.SLASH ? '/base/seen/one/' : '/seen/one')).status;
      assert.equal(shown, 200);
      assert.equal((await fetchRaw(servers[1], env.SLASH ? '/base/post/one/' : '/post/one')).status, 404);
      const own = ['/still', '/modern/7', '/xx/deep', '/api/new', '/icon.svg', '/favicon.ico', '/_next/static/nope.js', '/mw/about', '/mw/still', '/mw/json', '/mw/clone'];
      const paths = [...pages, ...rules, ...own, ...others.filter((path) => !path.startsWith('//'))].map((path) => path || '/');
      const all = [...paths, ...(env.PLAIN ? [] : paths.map((path) => `/fr${path}`)), ...data, '/_next/data/BUILD/seen/one.json', '/_next/data/BUILD/first.json', '/_next/data/BUILD/fr/first.json'];
      const at = (path) => [...new Set([path, env.SLASH ? path.replace(/\/?(\?.*)?$/, '/$1') : path])].map((path) => `${env.BASE ?? ''}${path}`);
      await compare(t, dir, servers, [...get([...new Set(all.flatMap(at))]), ...get(['/still', '/first', '/seen/one'].flatMap(at), { rsc: '1' })]);
    });
  }

  for (const kind of ['Node', 'Edge']) {
    test(`RTE-6 middleware on ${kind} sees locales and can change them`, { skip, concurrency: 8 }, async (t) => {
      const file = kind === 'Node' ? 'proxy.js' : 'middleware.js';
      const dir = await build(FIXTURE, { prepare: write({ ...app, [file]: proxy }) });
      const servers = await serve(dir);
      await firstVisits(t, dir, servers);
      const paths = ['', '/about', '/live?a=1', '/timed', '/post/one', '/mw/json', '/mw/about', '/mw/fr', '/mw/still', '/mw/go', '/mw/clone?a=1', '/mw/clone?go', '/mw/nope', '/nope', '/still', '/first', '/only/c'];
      const all = ['', '/en', '/fr', '/nl-NL', '/FR'].flatMap((locale) => paths.map((path) => locale + path || '/'));
      await compare(t, dir, servers, [
        ...get(all), ...get(data), ...get(data, { 'x-nextjs-data': '1' }), ...get(['/', '/fr', '/about', '/timed'], { 'x-middleware-prefetch': '1' }),
        ...paths.slice(1).map((path) => ['GET', path, { host: 'site.fr' }]),
      ]);
    });
  }
});
