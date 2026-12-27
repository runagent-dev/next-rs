// Middleware (`proxy.ts`, `middleware.ts`) against `next start`. In the fixture a request says what the
// middleware does, with the header `x-do` or the parameter `do`.
import assert from 'node:assert/strict';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, describe, test } from 'node:test';
import { compare } from './compare.mjs';
import { build, cleanup, fetchRaw, nextRs, nextStart, root, skip } from './harness.mjs';

after(cleanup);

/** The same middleware under its older name, which runs in the Edge sandbox. */
function asEdge(app) {
  renameSync(join(app, 'proxy.js'), join(app, 'middleware.js'));
  const text = readFileSync(join(app, 'middleware.js'), 'utf8');
  writeFileSync(join(app, 'middleware.js'), text.replace('export function proxy', 'export function middleware'));
}

/** Adds settings to next.config. */
function configure(app, settings) {
  const file = join(app, 'next.config.mjs');
  writeFileSync(file, readFileSync(file, 'utf8').replace('export default {', `export default {\n  ${settings},`));
}

async function until(server, pattern) {
  for (let i = 0; !pattern.test(server.log); i++) {
    if (i > 500) assert.fail(`${pattern} is not in the log:\n${server.log}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

// With an address, `next start` does not know itself by the name that middleware sees, and sends itself a
// request for each rewrite.
const hostname = 'localhost';

const as = (name, headers = {}) => ({ 'x-do': name, ...headers });
const text = { 'content-type': 'text/plain' };
const rsc = { rsc: '1' };

const requests = [
  // Every kind of output, with middleware that only adds a header.
  ...['/', '/static', '/dash?a=1&a=2&b=%20x', '/blog/built', '/blog/new', '/api/echo?q=1', '/legacy?x=1', '/old/1', '/old/2', '/hi.txt', '/nope', '/moved', '/before', '/after?b=2', '/caf%C3%A9', '/%ff', '/static/', '//static', '/_next/static/nope.js', '/_next/image?url=%2Fnope.png&w=64&q=75'].map((path) => ['GET', path]),
  ['HEAD', '/static'], ['POST', '/static'], ['OPTIONS', '/dash'], ['POST', '/hi.txt'],
  // The matchers.
  ...['/skipped', '/skipped/has', '/skipped/has?run=yes', '/skipped/has?run=no&run=yes', '/skipped/has?run=', '/skipped/missing', '/%73kipped', '/%73kipped/has'].map((path) => ['GET', path]),
  ['GET', '/skipped/missing', { 'x-no-proxy': '1' }],
  // Headers and cookies.
  ...['/', '/static', '/dash', '/hi.txt', '/legacy', '/old/1', '/api/echo', '/nope', '/moved'].flatMap((path) => ['headers', 'cookies', 'nothing'].map((name) => ['GET', path, as(name)])),
  ...['/api/cookies', '/api/app-cookies'].flatMap((path) => ['cookies', 'headers'].map((name) => ['GET', path, as(name, { cookie: 'session=old; own=1' })])),
  ...['/dash', '/legacy', '/api/echo', '/static'].map((path) => ['GET', path, as('request', { 'x-secret': 'a', 'x-kept': 'b', cookie: 'c=d; e=f' })]),
  // Middleware can take the host away, for the rules after it and for the app.
  ...['/by-host', '/dash', '/legacy', '/api/echo', '/static', '/nope'].flatMap((path) => [['GET', path], ['GET', path, as('hostless')], ['GET', path, as('fresh')]]),
  ['POST', '/api/echo', as('hostless', text), 'x'],
  // Rules see the cookies of the client, and the page those of middleware.
  ...['bucket', 'unbucket', 'nothing'].flatMap((name) => [{}, { cookie: 'bucket=old; a=b' }].map((headers) => ['GET', '/by-cookie', as(name, headers)])),
  // A rule that has a place for one value, and the request has two.
  ...['/one', '/one-after'].flatMap((path) => [{}, as('nothing'), as('headers'), as('cookies'), as('status'), rsc].flatMap((headers) => ['?tag=a', '?tag=a&tag=b', '?tag=a&tag=b&_rsc'].map((query) => ['GET', path + query, headers]))),
  ['GET', '/_next/data/BUILD/one.json?tag=a&tag=b'], ['POST', '/one?tag=a&tag=b', as('read', text), 'x'],
  // The status of a prerendered route is its own.
  ...['nothing', 'status', 'headers', 'cookies'].map((name) => ['GET', '/fixed', as(name)]),
  ...['/hi.txt', '/dash', '/static', '/legacy', '/nope', '/fixed'].map((to) => ['GET', `/any?a=1&to=${encodeURIComponent(to)}`, as('clone')]),
  // As many parameters as the page gets.
  ['GET', `/dash?${'a=1&'.repeat(1000)}last=1`, as('see')], ['GET', `/api/echo?${'a=1&'.repeat(1000)}last=1`, as('nothing')],
  ...['fresh', 'headers', 'status'].flatMap((name) => ['/old/1', '/old/2', '/legacy'].map((path) => ['GET', `/_next/data/BUILD${path}.json`, as(name)])),
  // Only what needs no run of the page is there before somebody clicks.
  ...['/', '/static', '/dash', '/blog/built', '/blog/new', '/legacy', '/old/1', '/old/2', '/hi.txt', '/nope', '/api/echo', '/_next/data/BUILD/old/1.json', '/_next/data/BUILD/legacy.json'].map((path) => ['GET', path, { 'x-middleware-prefetch': '1' }]),
  ['GET', '/api/cookies?a=1', rsc], ['GET', '/api/cookies?a=1&_rsc=x', rsc],
  // What a client says for us.
  ['GET', '/dash', { 'x-middleware-next': '1', 'x-middleware-rewrite': '/static', 'x-middleware-override-headers': 'x-a' }],
  // What the middleware sees.
  ...['/', '/a/b?c=d&c=e', '/caf%C3%A9?x=%C3%A9+y', '/a/', '/before?z=1', '/_next/data/BUILD/legacy.json?a=1', '/_next/data/BUILD/index.json', '/_next/data/BUILD/index/legacy.json', '/_next/data/BUILD/index/old/1.json', '/_next/data/BUILD/index/index.json', '/_next/data/BUILD/index/[a].json', '/_next/data/other/legacy.json', '/dash?nxtPa=1&_rsc=abc'].map((path) => ['GET', path, as('see')]),
  ['GET', '/dash?_rsc', as('see', rsc)],
  ['POST', '/dash', as('see'), 'x'],
  // Bodies.
  ...['body', 'read', 'headers', 'request'].flatMap((name) => ['POST', 'PUT'].map((method) => [method, '/api/echo', as(name, text), 'héllo'])),
  ['POST', '/api/echo', as('read', { ...text, 'transfer-encoding': 'chunked' }), 'a body without a length'],
  ['POST', '/api/echo', as('read', text), 'x'.repeat(300_000)],
  ['POST', '/api/echo', as('body')], ['GET', '/api/echo', as('read')],
  // Answers of its own.
  ...['stream', 'empty', 'location', 'throw', 'elsewhere', 'permanent'].flatMap((name) => ['GET', 'HEAD', 'POST'].map((method) => [method, '/dash', as(name)])),
  ['GET', '/legacy', as('throw')], ['GET', '/hi.txt', as('throw')], ['GET', '/dash?_rsc', as('throw', rsc)], ['GET', '/dash', as('throw', rsc)],
  ...['/static', '/static?a=b', 'https://example.com/x', '//example.com/x'].flatMap((to) => ['redirect'].map((name) => ['GET', `/dash?do=${name}&to=${encodeURIComponent(to)}`])),
  // Rewrites.
  ...['/static', '/dash?new=1', '/blog/built', '/blog/other', '/api/echo?z=1', '/legacy', '/legacy?y=2', '/old/1', '/old/3', '/hi.txt', '/nope', '/before', '/after', '/moved', '/?a=1&a=2', '/caf%C3%A9'].flatMap((to) => [
    ['GET', `/any?do=rewrite&to=${encodeURIComponent(to)}`],
    // Another path, because the first request for one fills the cache.
    ['GET', `/static?do=status&to=${encodeURIComponent(to.replace(/other|3$/, '9'))}`],
  ]),
  ['POST', '/any?do=rewrite&to=%2Fapi%2Fecho', text, 'sent on'],
  // To a path that nobody can decode.
  ...['/old/%2', '/blog/%2', '/legacy/%2'].flatMap((to) => [['GET', to], ['GET', `/any?do=rewrite&to=${encodeURIComponent(to)}`]]),
  ...['/', '/static', '/dash', '/hi.txt', '/legacy', '/old/1', '/api/echo', '/nope'].map((path) => ['GET', path, as('status')]),
  // The client of the App Router.
  ...['/static', '/dash', '/blog/built', '/nope'].map((path) => ['GET', `${path}?_rsc`, rsc]),
  ...['/static', '/dash?new=1', '/blog/built', '/before'].map((to) => ['GET', `/any?do=rewrite&to=${encodeURIComponent(to)}&_rsc`, rsc]),
  ['GET', '/any?do=redirect&to=%2Fstatic&_rsc', rsc],
  // The client of the Pages Router.
  ...['/legacy.json?x=1', '/old/1.json', '/old/2.json', '/index/legacy.json', '/index/old/1.json', '/index/index.json', '/nope.json', '/dash.json', '/static.json', '/index.json'].flatMap((path) => [
    ['GET', `/_next/data/BUILD${path}`],
    ['GET', `/_next/data/BUILD${path}`, { 'x-nextjs-data': '1', 'x-middleware-prefetch': '1' }],
  ]),
  ...['/legacy', '/old/1', '/dash', '/nope', '/hi.txt'].map((to) => ['GET', `/_next/data/BUILD/any.json?do=rewrite&to=${encodeURIComponent(to)}`]),
  ['GET', '/_next/data/BUILD/any.json?do=redirect&to=%2Flegacy'], ['GET', '/_next/data/BUILD/any.json?do=redirect&to=https%3A%2F%2Fexample.com%2F'],
  ['GET', '/_next/data/BUILD/legacy.json', as('throw')], ['GET', '/_next/data/BUILD/legacy.json', as('stream')],
];

describe('middleware', { concurrency: 4 }, () => {
  for (const [name, prepare] of [['proxy.ts on Node', undefined], ['middleware.ts in the Edge sandbox', asEdge]]) {
    test(`RTE-6 ${name} equals next start`, { skip, concurrency: 8 }, async (t) => {
      const app = await build('fixtures/apps/middleware', { prepare });
      const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
      await compare(t, app, servers, requests);

      await t.test('RTE-6 data that the client has', async () => {
        const path = `/_next/data/${readFileSync(join(app, '.next/BUILD_ID'), 'utf8')}/old/1.json`;
        for (const action of ['status', 'nothing']) {
          const [theirs, ours] = await Promise.all(servers.map(async (server) => {
            const { headers } = await fetchRaw(server, path, { headers: as('nothing') });
            const again = await fetchRaw(server, path, { headers: as(action, { 'if-none-match': headers.etag[0] }) });
            return [again.status, again.headers['x-nextjs-matched-path']];
          }));
          assert.deepEqual(ours, theirs, action);
          assert.equal(ours[0], 304);
        }
      });

      await t.test('SEC-2 a client cannot speak for it', async () => {
        const headers = { 'x-middleware-request-x-a': '1', 'x-middleware-subrequest': 'middleware:middleware:middleware:middleware:middleware', 'x-next-rs': '{}' };
        const { body } = await fetchRaw(servers[1], '/dash', { headers });
        assert.match(body, /\{&quot;seen&quot;:\{&quot;x-proxy-ran&quot;:&quot;yes&quot;\}/);
      });

      await t.test('its answer streams', async () => {
        const chunks = [];
        await fetchRaw(servers[1], '/dash', { headers: { ...as('stream'), 'accept-encoding': 'identity' }, onChunk: (chunk) => chunks.push(chunk) });
        assert.equal(chunks.join(''), 'part 3\npart 2\npart 1\n');
        assert.ok(chunks.length > 1);
      });
    });
  }

  test('RTE-6 middleware that keeps the slash of an address equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, 'trailingSlash: true') });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    await compare(t, app, servers, ['/hi.txt', '/hi.txt/', '/dash', '/static', '/legacy', '/old/1', '/nope', '/fixed'].flatMap((to) => ['clone', 'rewrite'].map((name) => ['GET', `/any/?a=1&to=${encodeURIComponent(to)}`, as(name)])));
  });

  test('RTE-6 middleware with a base path and trailing slashes equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, "basePath: '/base', trailingSlash: true") });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    const to = (path) => encodeURIComponent(path);
    await compare(t, app, servers, [
      ...['/base/', '/base', '/', '/static', '/base/static', '/base/static/', '/base/hi.txt', '/base/hi.txt/', '/base/nope/', '/base/moved/', '/base/before/', '/base/skipped/', '/skipped/', '/base/legacy/?a=1', '/base/old/1/'].flatMap((path) => [['GET', path], ['GET', path, as('see')], ['GET', path, as('headers')]]),
      ...['/base/static', '/base/static/', '/static', '/base', '/base/legacy/', '/base/old/1/', '/base/nope/', '/base/hi.txt', '/base/before/'].flatMap((path) => [
        ['GET', `/base/any/?do=rewrite&to=${to(path)}`],
        ['GET', `/base/any/?do=redirect&to=${to(path)}`],
        ['GET', `/base/_next/data/BUILD/any.json?do=rewrite&to=${to(path)}`],
        ['GET', `/base/_next/data/BUILD/any.json?do=redirect&to=${to(path)}`],
      ]),
      ...['/legacy', '/legacy/', '/old/1/'].map((path) => ['GET', `/base/_next/data/BUILD/any.json?do=rewrite&to=${to(path)}`]),
      ...['legacy', 'old/1', 'old/2', 'index', 'nope'].flatMap((page) => [['GET', `/base/_next/data/BUILD/${page}.json`], ['GET', `/base/_next/data/BUILD/${page}.json`, as('see')]]),
      ['GET', '/base/any/?do=permanent'], ['GET', '/base/any/?do=elsewhere'],
    ]);
  });

  for (const [name, base, settings] of [
    ['', '', ''],
    [' and a base path', '/base', "basePath: '/base', "],
    [' and languages', '', "i18n: { locales: ['en', 'fr'], defaultLocale: 'en', localeDetection: false }, "],
  ]) {
    test(`SEC-2 RTE-6 data with a slash at the end${name} does not get past middleware`, { skip, concurrency: 8 }, async (t) => {
      const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, `${settings}skipTrailingSlashRedirect: true`) });
      const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
      const locale = settings.includes('i18n') ? ['', '/en', '/fr'] : [''];
      const data = locale.flatMap((l) => ['/legacy', '/old/1', '/old/8', '/index', '/nope', '/dash'].map((page) => `${base}/_next/data/BUILD${l}${page}.json`));
      // Reviewed differences for a slash at the end: with a base path, or without a language in the address, middleware
      // in `next start` does not see the page, and lets it pass. With languages, what has no data gets other pages.
      const isCompared = (path) => !base && (locale.length === 1 || /BUILD\/(en|fr)\/(legacy|old)/.test(path));
      const buildId = readFileSync(join(app, '.next/BUILD_ID'), 'utf8');
      for (const page of ['legacy', 'old/1', 'old/8', 'dash']) {
        for (const l of locale) {
          const { status, headers } = await fetchRaw(servers[1], `${base}/_next/data/${buildId}${l}/${page}.json/`, { headers: as('guard') });
          assert.deepEqual([status, headers.location], [307, [`/login?from=/${page}`]], l);
        }
      }
      const paths = [...data, ...data.map((path) => `${path}/`).filter(isCompared), `${base}/legacy/`, `${base}/old/1/`, `${base}/dash/`, `${base}/_next/data/other/legacy.json/`, `${base}/_next/data/BUILD/legacy/`];
      // The first visit makes some of these pages, and the requests come in any order.
      for (const server of servers) await Promise.all(paths.map((path) => fetchRaw(server, path.replace('BUILD', buildId), { headers: as('nothing') })));
      await compare(t, app, servers, paths.flatMap((path) => ['guard', 'see', 'nothing'].map((action) => ['GET', path, as(action)])));
    });
  }

  test('SEC-2 RTE-6 data behind `assetPrefix` does not get past middleware', { skip, concurrency: 8 }, async (t) => {
    for (const base of ['', '/base']) {
      const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, `assetPrefix: '/cdn', basePath: '${base}'`) });
      const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
      const buildId = readFileSync(join(app, '.next/BUILD_ID'), 'utf8');
      // Reviewed difference: in `next start` middleware sees only the address in `/cdn`, and lets it pass.
      for (const page of ['legacy', 'old/1', 'old/8']) {
        const { status, headers } = await fetchRaw(servers[1], `/cdn/_next/data/${buildId}/${page}.json`, { headers: as('guard') });
        assert.deepEqual([status, headers.location], [307, [`/login?from=/${page}`]], base);
        // The rule of the build for `assetPrefix` takes small and capital letters.
        for (const prefix of ['/CDN/_next', '/cdn/_NEXT']) {
          const other = await fetchRaw(servers[1], `${prefix}/data/${buildId}/${page}.json`, { headers: as('guard') });
          assert.deepEqual([other.status, other.headers.location], [307, [`/login?from=/${page}`]], prefix + base);
        }
      }
      await compare(t, app, servers, [
        ...['guard', 'see', 'nothing'].flatMap((name) => ['/dash', '/legacy', '/old/1', '/_next/data/BUILD/legacy.json', '/_next/data/BUILD/old/1.json'].map((path) => ['GET', base + path, as(name)])),
        ['GET', '/cdn/_next/static/nope.js', as('nothing')], ['GET', '/cdn/_next/data/other/legacy.json', as('nothing')],
      ]);
    }
  });

  test('RTE-6 data outside of the base path is not found, also with files on another host', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, "assetPrefix: 'https://cdn.test', basePath: '/base'") });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    const buildId = readFileSync(join(app, '.next/BUILD_ID'), 'utf8');
    for (const server of servers) {
      for (const page of ['legacy', 'old/1']) {
        // Reviewed difference: the 404 of `next start` is `{}`, and ours is the page for it.
        assert.equal((await fetchRaw(server, `/_next/data/${buildId}/${page}.json`, { headers: as('nothing') })).status, 404);
      }
    }
    await compare(t, app, servers, ['guard', 'nothing'].flatMap((name) => ['legacy', 'old/1'].map((page) => ['GET', `/base/_next/data/BUILD/${page}.json`, as(name)])));
  });

  test('RTE-1 RTE-6 the data of a page is that of the best route of both folders', { skip, concurrency: 8 }, async (t) => {
    const page = 'export const getServerSideProps = ({ params }) => ({ props: { params } });\nexport default ({ params }) => <p>{JSON.stringify(params)}</p>;';
    const files = {
      'app/query/[[...path]]/page.jsx': 'export default async ({ params }) => <p>app {JSON.stringify(await params)}</p>;',
      'pages/[...rest].jsx': page,
      'pages/plain/[id].jsx': 'export default () => <p>no data</p>;',
      'pages/shown/[id].jsx': page,
    };
    const app = await build('fixtures/apps/middleware', {
      prepare(dir) {
        for (const [file, text] of Object.entries(files)) {
          mkdirSync(dirname(join(dir, file)), { recursive: true });
          writeFileSync(join(dir, file), text);
        }
      },
    });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    // The first visit makes them, and which one is the first would be luck.
    await compare(t, app, servers, ['/old/9', '/blog/new'].map((path) => ['GET', path]));
    const paths = ['/query', '/query/a', '/query/a/b', '/plain/1', '/shown/1', '/other', '/other/a', '/legacy', '/old/1', '/old/9', '/dash', '/blog/new', '/index'];
    await compare(t, app, servers, paths.flatMap((path) => [
      ['GET', path], ...[{}, { 'x-middleware-prefetch': '1' }].map((headers) => ['GET', `/_next/data/BUILD${path}.json`, headers]),
      ...['GET', 'POST'].map((method) => [method, `/_next/data/BUILD/any.json?to=${encodeURIComponent(path)}`, as('clone')]),
    ]));
  });

  for (const base of ['', '/base']) {
    test(`RTE-1 RTE-6 a path that a page does not have${base && ', with a base path'}`, { skip, concurrency: 8 }, async (t) => {
      const heard = 'export const getServerSideProps = ({ params, req }) => ({ props: { params, heard: req.headers["next-url"] ?? null } });\nexport default (props) => <p>{JSON.stringify(props)}</p>;';
      const only = (at) => `export const getStaticPaths = () => ({ paths: ['/${at}/a'], fallback: false });\nexport const getStaticProps = ({ params }) => ({ props: params });\nexport default ({ id }) => <p>{id}</p>;`;
      const kept = "export const dynamicParams = false;\nexport const generateStaticParams = () => [{ id: 'a' }];\nexport default async ({ params }) => <p>{(await params).id}</p>;";
      const files = {
        'pages/only/[...rest].jsx': heard,
        // Nothing else has their other paths.
        'pages/single/[id].jsx': only('single'),
        'app/alone/[id]/page.jsx': kept,
        'pages/only/[id].jsx': only('only'),
        'pages/api/heard.js': 'export default (req, res) => res.json({ heard: req.headers["next-url"] ?? null });',
        'app/kept/[id]/page.jsx': kept,
        'app/kept/[...rest]/page.jsx': 'export default async ({ params }) => <p>rest {JSON.stringify(await params)}</p>;',
      };
      const app = await build('fixtures/apps/middleware', {
        prepare(dir) {
          if (base) configure(dir, `basePath: '${base}'`);
          const config = join(dir, 'next.config.mjs');
          writeFileSync(config, readFileSync(config, 'utf8').replace('fallback: []', "fallback: [{ source: '/only/:id', destination: '/dash?from=fallback' }]"));
          for (const [file, text] of Object.entries(files)) {
            mkdirSync(dirname(join(dir, file)), { recursive: true });
            writeFileSync(join(dir, file), text);
          }
        },
      });
      const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
      const paths = ['/only/a', '/only/c', '/only/a/b', '/kept/a', '/kept/c', '/kept/a/b', '/single/a', '/single/c', '/alone/a', '/alone/c'];
      await compare(t, app, servers, paths.flatMap((path) => [
        ...[{}, as('nothing'), rsc].map((headers) => ['GET', base + path, headers]), // Reviewed difference: here `next start` fails with 500 when a wider route has the path (decision 0005).
        ...(base + path === '/kept/c' ? [] : [['GET', `${base}${path}?_rsc`, rsc]]),
        // Known difference (decision 0005): `next start` refuses the method before it looks for the path.
        ...(/^\/(only|single)\/c$/.test(path) ? [] : [['POST', base + path]]),
        ['GET', `${base}/_next/data/BUILD${path}.json`], ['GET', `${base}/any?to=${encodeURIComponent(path)}`, as('clone')],
      ]));
      await compare(t, app, servers, ['/api/heard', '/only/a/b', '/legacy'].map((path) => ['GET', base + path, { 'next-url': '/from' }]));
    });
  }

  for (const more of [{}, { BASE: '/base' }, { PROXY: '0' }, { BASE: '/base', PROXY: '0' }]) {
    test(`RTE-6 a rule for data of another build applies ${JSON.stringify(more)}`, { skip, concurrency: 8 }, async (t) => {
      const base = more.BASE ?? '';
      const app = await build('fixtures/apps/middleware', {
        env: { BUILD_NAME: 'newest' },
        prepare(dir) {
          configure(dir, `generateBuildId: () => 'newest'${base && `, basePath: '${base}'`}`);
          if (more.PROXY) rmSync(join(dir, 'proxy.js'));
          mkdirSync(join(dir, 'pages/wide'), { recursive: true });
          writeFileSync(join(dir, 'pages/wide/[...rest].jsx'), 'export const getServerSideProps = ({ params }) => ({ props: { params } });\nexport default ({ params }) => <p>{JSON.stringify(params)}</p>;');
        },
      });
      const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
      const paths = ['kept', 'moved', 'api', 'again', 'older'].flatMap((name) => ['old/1', 'wide/a/b', 'legacy', 'nope'].map((page) => `${base}/_next/data/${name}/${page}.json`));
      await compare(t, app, servers, paths.flatMap((path) => [['GET', path], ['GET', path, { 'x-nextjs-data': '1' }]]));
    });
  }

  for (const base of ['', '/base']) {
    test(`RTE-1 RTE-2 data names the deployment that it is from${base && ', with a base path'}`, { skip, concurrency: 8 }, async (t) => {
      const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, `deploymentId: 'demo-1'${base && `, basePath: '${base}'`}`) });
      const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
      const buildId = readFileSync(join(app, '.next/BUILD_ID'), 'utf8');
      for (const server of servers) {
        const { headers } = await fetchRaw(server, `${base}/_next/data/${buildId}/old/1.json`);
        assert.deepEqual(headers['x-nextjs-deployment-id'], ['demo-1']);
      }
      await compare(t, app, servers, ['/', '/static', '/dash', '/blog/built', '/legacy', '/old/1', '/nope'].flatMap((path) => [
        ['GET', base + path], ['GET', `${base}${path}?_rsc`, rsc], ['GET', `${base}${path}?_rsc=_i_aeImnuN6u1u1r`, { ...rsc, 'next-router-prefetch': '1', 'next-router-segment-prefetch': '/_tree' }],
        ['GET', `${base}/_next/data/BUILD${path === '/' ? '/index' : path}.json`], ['GET', `${base}/_next/data/BUILD${path === '/' ? '/index' : path}.json`, as('nothing')],
      ]));
    });
  }

  test('RTE-6 middleware of an app without a pages folder equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/app-only', { prepare: (dir) => cpSync(join(root, 'fixtures/apps/middleware/proxy.js'), join(dir, 'proxy.js')) });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    await compare(t, app, servers, ['/', '/nope'].flatMap((path) => ['headers', 'throw', 'see', 'fresh'].flatMap((name) => [['GET', path, as(name)], ['GET', `${path}?_rsc`, as(name, rsc)]])));
  });

  test('RTE-6 middleware of an app without an app folder equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/pages-error', { prepare: (dir) => cpSync(join(root, 'fixtures/apps/middleware/proxy.js'), join(dir, 'proxy.js')) });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    const paths = ['/', '/nope', '/404', '/500', '/_next/data/BUILD/index.json', '/_next/data/BUILD/nope.json', '/_next/data/BUILD/404.json', '/_next/data/BUILD/500.json'];
    await compare(t, app, servers, paths.flatMap((path) => [['GET', path], ['HEAD', path], ...['headers', 'status', 'throw', 'see'].map((name) => ['GET', path, as(name)])]));
  });

  test('RTE-1 RTE-6 an intercepting route behind middleware and a parameter equals next start', { skip, concurrency: 8 }, async (t) => {
    const files = {
      'proxy.js': `import { NextResponse } from 'next/server';
export function proxy({ nextUrl }) {
  if (nextUrl.pathname.startsWith('/en')) return;
  nextUrl.pathname = '/en' + nextUrl.pathname;
  return NextResponse.rewrite(nextUrl);
}
export const config = { matcher: ['/((?!_next).*)'] };`,
      'app/[lang]/layout.jsx': 'export default ({ children, modal }) => <><div>{children}</div><div>{modal}</div></>;',
      'app/[lang]/page.jsx': 'export default () => <p>list</p>;',
      'app/[lang]/@modal/default.jsx': 'export default () => null;',
      'app/[lang]/[user]/p/[id]/page.jsx': 'export default async ({ params }) => <p>page {JSON.stringify(await params)}</p>;',
      'app/[lang]/@modal/(.)[user]/p/[id]/page.jsx': 'export default async ({ params }) => <p>modal {JSON.stringify(await params)}</p>;',
      'app/[lang]/more/[...rest]/page.jsx': 'export default async ({ params }) => <p>page {JSON.stringify(await params)}</p>;',
      'app/[lang]/@modal/(.)more/[...rest]/page.jsx': 'export default async ({ params }) => <p>modal {JSON.stringify(await params)}</p>;',
    };
    const app = await build('fixtures/apps/app-only', { prepare: (dir) => {
      rmSync(join(dir, 'app'), { recursive: true });
      const all = { ...files, 'app/layout.jsx': 'export default ({ children }) => <html><body>{children}</body></html>;' };
      for (const [file, content] of Object.entries(all)) {
        mkdirSync(dirname(join(dir, file)), { recursive: true });
        writeFileSync(join(dir, file), content);
      }
    } });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    const prefetch = { 'next-router-prefetch': '1', 'next-router-segment-prefetch': '/_tree' };
    const requests = [];
    for (const path of ['/', '/ann/p/1', '/en/ann/p/1', '/a%20b/p/%C3%A9', '/more/a/b']) {
      requests.push(['GET', path], ['GET', path, { 'next-url': '/en' }]);
      for (const from of ['/en', '/en/x', '/', undefined]) {
        for (const more of [{}, prefetch]) {
          const headers = { ...rsc, ...more, ...(from && { 'next-url': from }) };
          // The address with the hash of these headers, which shows the page.
          const { headers: { location } } = await fetchRaw(servers[0], path, { headers });
          requests.push(['GET', path, headers], ['GET', location?.[0] ?? `${path}?_rsc`, headers]);
        }
      }
    }
    const list = requests.find(([, path, headers]) => path.startsWith('/ann/p/1?') && headers['next-url'] === '/en');
    assert.match((await fetchRaw(servers[1], list[1], { headers: { ...list[2], 'accept-encoding': 'identity' } })).body, /modal .*ann/);
    await compare(t, app, servers, requests);
    // Reviewed difference: `next start` fails with 500 when middleware rewrites to a path that nobody can decode.
    assert.equal((await fetchRaw(servers[1], '/%2/p/1')).status, 400);
  });

  test('RTE-6 middleware that sees addresses as they are equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, 'skipProxyUrlNormalize: true') });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    await compare(t, app, servers, [
      ...['/static/?a=1', '/dash?a=1&b=2&a=3', '/_next/data/BUILD/legacy.json?a=1', '/_next/data/BUILD/old/1.json', '/_next/data/BUILD/index.json'].flatMap((path) => [['GET', path], ['GET', path, as('see')]]),
      ['GET', '/dash?_rsc=x', as('see', rsc)],
      ...['/legacy', '/old/1', '/static', '/_next/data/BUILD/legacy.json'].flatMap((to) => [
        ['GET', `/any?do=rewrite&to=${encodeURIComponent(to)}`],
        ['GET', `/_next/data/BUILD/any.json?do=rewrite&to=${encodeURIComponent(to)}`],
        ['GET', `/_next/data/BUILD/any.json?do=redirect&to=${encodeURIComponent(to)}`],
      ]),
    ]);
  });

  test('RTE-6 middleware that sees addresses as they are, with trailing slashes, equals next start', { skip, concurrency: 8 }, async (t) => {
    const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, 'skipProxyUrlNormalize: true, trailingSlash: true') });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    await compare(t, app, servers, [
      ...['/', '/static/', '/static', '/legacy/?a=1', '/_next/data/BUILD/legacy.json?a=1', '/_next/data/BUILD/old/1.json', '/_next/data/BUILD/index.json'].flatMap((path) => [['GET', path], ['GET', path, as('see')]]),
      ...['/legacy', '/legacy/', '/old/1/', '/static/'].flatMap((to) => ['rewrite', 'redirect'].flatMap((name) => [
        ['GET', `/any/?do=${name}&to=${encodeURIComponent(to)}`],
        ['GET', `/_next/data/BUILD/any.json?do=${name}&to=${encodeURIComponent(to)}`],
      ])),
    ]);
  });

  test('RTE-6 no more of a body reaches the app than the limit', { skip }, async (t) => {
    const app = await build('fixtures/apps/middleware', { prepare: (dir) => configure(dir, "experimental: { proxyClientMaxBodySize: '1kb' }") });
    const servers = await Promise.all([nextStart(app, { hostname }), nextRs(app, { hostname })]);
    await compare(t, app, servers, ['read', 'body', 'headers'].flatMap((name) => [1000, 1024].map((length) => ['POST', '/api/echo', as(name, text), 'x'.repeat(length)])));
    const [a, b] = await Promise.all(servers.map((s) => fetchRaw(s, '/api/echo', { method: 'POST', headers: text, body: 'x'.repeat(1025) })));
    // Reviewed difference: `next start` drops the whole chunk that is too much. We keep what fits.
    assert.deepEqual([a.status, JSON.parse(a.body).length], [200, 0]);
    assert.deepEqual([b.status, JSON.parse(b.body).length], [200, 1024]);
    assert.match(servers[1].log, /longer than 1024 bytes/);
  });

  for (const [name, prepare] of [['proxy.ts', undefined], ['Edge middleware', asEdge]]) {
    test(`BLD-1 RTE-6 a build with ${name} has all that it needs`, { skip }, async (t) => {
      const app = await build('fixtures/apps/middleware', { prepare });
      // Away from the folders that Node would look in.
      const away = mkdtempSync(join(tmpdir(), 'next-rs-away-'));
      t.after(() => rmSync(away, { recursive: true, force: true }));
      cpSync(join(app, '.next-rs'), join(away, '.next-rs'), { recursive: true, verbatimSymlinks: true });
      const server = await nextRs(away);
      assert.deepEqual((await fetchRaw(server, '/dash')).headers['x-proxy-ran'], ['yes'], server.log);
      // On an address without a name too, a rewrite stays inside the server.
      const { status, headers } = await fetchRaw(server, '/any?do=rewrite&to=%2Fstatic');
      assert.deepEqual([status, headers['x-middleware-rewrite'], headers['x-proxy-ran']], [200, ['/static'], undefined]);

      // Without a host, the page hears of the name of the server, as with `next start -H 127.0.0.1`.
      const { forwarded } = JSON.parse((await fetchRaw(server, '/api/echo', { headers: as('fresh') })).body);
      assert.deepEqual(forwarded, ['x-forwarded-for', 'x-forwarded-host: 127.0.0.1', 'x-forwarded-port', 'x-forwarded-proto']);

      await fetchRaw(server, '/static', { headers: as('later') });
      await until(server, /the proxy is done/);

      // `res.revalidate()` does not pass through it.
      assert.equal((await fetchRaw(server, '/api/refresh?path=/old/1')).body, '{"done":true}', server.log);

      const gone = new AbortController();
      const waiting = fetchRaw(server, '/static', { headers: as('wait'), signal: gone.signal }).catch(() => {});
      await until(server, /the proxy waits/);
      gone.abort();
      await waiting;
      await until(server, /the client is gone/);
    });
  }
});
