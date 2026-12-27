// UPSTREAM is the address of another server, also when the app runs.
const to = process.env.UPSTREAM;
// The same server by a name that `clientParamParsingOrigins` does not have.
const far = to?.replace('127.0.0.1', 'localhost');

// With languages, only the pages folder has them, which the test adds.
const page = process.env.LANGS === '1' ? '/view' : '/query';

export default {
  basePath: process.env.BASE,
  trailingSlash: process.env.SLASH === '1',
  skipTrailingSlashRedirect: process.env.AS_IS === '1',
  i18n: process.env.LANGS === '1' ? { locales: ['en', 'fr'], defaultLocale: 'en', localeDetection: false } : undefined,
  headers: async () => [
    { source: '/:path*', headers: [{ key: 'x-config', value: 'yes' }] },
    // The parameter has the letters of the key.
    { source: '/named/head', has: [{ type: 'header', key: 'x-tenant' }], headers: [{ key: 'x-own', value: 'https://:xtenant.test/:xtenant' }, { key: 'x-:xtenant', value: ':xtenant' }] },
    { source: '/cookies/:id', headers: [{ key: 'Set-Cookie', value: 'a=1' }, { key: 'x-id', value: ':id' }, { key: 'Set-Cookie', value: 'b=:id' }, { key: 'set-cookie', value: 'c=3' }] },
    // Two rules that differ only in what they set.
    { source: '/one/heads', has: [{ type: 'query', key: 'tag' }], headers: [{ key: 'x-tags', value: ':tag*' }] },
    { source: '/one/heads', has: [{ type: 'query', key: 'tag' }], headers: [{ key: 'x-tag', value: ':tag' }] },
    { source: '/one/head', has: [{ type: 'query', key: 'tag' }], headers: [{ key: 'x-tag', value: ':tag' }] },
  ],
  redirects: async () => [
    { source: '/docs/:path*', destination: '/guide/:path*', permanent: false },
    { source: '/docs-in/:path*', destination: '/guide/:path*/all', permanent: false },
    { source: '/one/go', has: [{ type: 'query', key: 'tag' }], destination: '/guide/:tag', permanent: false },
    { source: '/named/go/:id', has: [{ type: 'header', key: 'x-tenant' }], destination: '/guide/:id?own=:xtenant', permanent: false },
    { source: '/named/away', has: [{ type: 'header', key: 'x-tenant' }], destination: 'https://:xtenant.test/:xtenant', permanent: false },
    { source: '/top/:path*', destination: '/:path*', permanent: false },
    { source: '/away/:path*', destination: 'https://away.test/x/:path*', permanent: false },
    { source: '/away-top/:path*', destination: 'https://away.test/:path*', permanent: false },
  ],
  rewrites: async () => ({
    beforeFiles: [
      { source: '/up/:path*', destination: `${to}/:path*` },
      { source: '/user/:id', destination: `${to}/by-query?id=:id&own=1` },
      { source: '/fixed/:a/:b*', destination: `${to}/fixed` },
      { source: '/has', has: [{ type: 'query', key: 'name', value: '(?<who>.*)' }], destination: `${to}/hello/:who` },
      { source: '/vendor/:path*', destination: `${to}/app/:path*` },
      { source: '/vendor-in/:path*', destination: `${to}/app/:path*/end` },
      { source: '/vendor-one/:a?', destination: `${to}/app/:a?` },
      { source: '/vendor-dot/:path*', destination: `${to}/app.:path*` },
      { source: '/inside/:path*', destination: '/app/:path*' },
      { source: '/home/:path*', destination: '/:path*' },
      // The other parameters go into the query when the request has none of those in the path.
      { source: '/store/:tenant/:path*', destination: `${to}/catalog/:path*` },
      { source: '/shop/:tenant/:path*', destination: `${page}/:path*` },
      { source: '/shop-own/:tenant/:kind/:path*', destination: `${page}/:path*?tenant=own&z=1` },
      { source: '/shop-all/:tenant/:path*', destination: `${page}/:tenant/:path*` },
      { source: '/shop-two/:list*/end/:path*', destination: `${page}/:path*` },
      { source: '/by-host/:path*', has: [{ type: 'host', value: '(?<tenant>.*)\\.test' }], destination: `${page}/:path*` },
      { source: '/by-host-only', has: [{ type: 'host', value: '(?<tenant>.*)\\.test' }], destination: `${page}` },
      { source: '/by-host-name', has: [{ type: 'host', value: 'acme.test' }], destination: `${page}` },
      { source: '/by-header/:path*', has: [{ type: 'header', key: 'x-tenant' }], destination: `${page}/:path*` },
      // The parameter has the letters of the key. (The build refuses it in a path of this site.)
      { source: '/named/up/:path*', has: [{ type: 'header', key: 'X-Tenant' }], destination: `${to}/t/:xtenant/:path*` },
      { source: '/named/in/:path*', has: [{ type: 'header', key: 'x-tenant' }], destination: `${page}/:path*?own=:xtenant` },
      { source: '/named/list/:id', has: [{ type: 'header', key: 'x-tenant' }], destination: `${to}/t/:xtenant*` },
      { source: '/named/query/:id', has: [{ type: 'header', key: 'x-tenant' }], destination: `${to}/q?own=:xtenant` },
      { source: '/named/choose', has: [{ type: 'query', key: 'product-id' }], destination: `${to}/t/:productid` },
      { source: '/named/chosen', has: [{ type: 'query', key: 'product-id' }], destination: `${page}?chosen=:productid` },
      // Two rules with one source.
      { source: '/help/:path*', has: [{ type: 'cookie', key: 'beta', value: 'yes' }], destination: `${to}/support/:path*?mode=beta` },
      { source: '/help/:path*', destination: `${to}/docs` },
      { source: '/learn/:path*', has: [{ type: 'cookie', key: 'beta', value: 'yes' }], destination: `${page}?mode=beta` },
      { source: '/learn/:path*', destination: `${page}` },
      // A condition keeps all values of a parameter, also the empty ones.
      { source: '/search', has: [{ type: 'query', key: 'tag' }], destination: `${to}/results` },
      { source: '/search-in', has: [{ type: 'query', key: 'tag' }], destination: `${page}` },
      { source: '/search-as', has: [{ type: 'query', key: 'tag', value: '(?<one>.*)' }], destination: `${page}?own=:one` },
      { source: '/tags/:rest*', has: [{ type: 'query', key: 'tag' }], destination: `${to}/tags/:tag*` },
      { source: '/tags-in', has: [{ type: 'query', key: 'tag' }], destination: `${page}/:tag*?all=:tag*` },
      // The same as one value, which a repeated parameter is not.
      { source: '/one/up', has: [{ type: 'query', key: 'tag' }], destination: `${to}/tags/:tag` },
      { source: '/one/in', has: [{ type: 'query', key: 'tag' }], destination: `${page}/:tag` },
      { source: '/one/query', has: [{ type: 'query', key: 'tag' }], destination: `${to}/tags?own=:tag` },
      // A list stays one, also with one part.
      { source: '/one/list/:tag*', destination: '/one/up' },
      { source: '/one/lists/:tag*', destination: '/tags-in' },
      // A file, also with a slash at the end.
      { source: '/note-as', destination: '/note.txt' },
      { source: '/note-slash', destination: '/note.txt/' },
      // One rewrite after another.
      { source: '/pick/:path*', destination: '/pick-next' },
      { source: '/pick-next', has: [{ type: 'query', key: 'path', value: 'sale' }], destination: `${page}?chosen=sale` },
      { source: '/pick-next', destination: `${page}?chosen=all` },
      { source: '/sort/:path*', destination: '/sort-next' },
      { source: '/sort-next', has: [{ type: 'query', key: 'path' }], destination: '/chain-next' },
      { source: '/sort-as/:path*', destination: '/sort-as-next' },
      { source: '/sort-as-next', has: [{ type: 'query', key: 'path', value: '(?<last>.*)' }], destination: `${to}/sorted/:last` },
      { source: '/chain/:path*', destination: '/chain-next' },
      { source: '/chain-next', destination: `${to}/chained` },
      { source: '/chain-in/:path*', destination: '/chain-own?kept=:path*' },
      { source: '/chain-own', destination: `${page}?path=own` },
      { source: '/chain-list/:path*', destination: '/chain-last' },
      { source: '/chain-last', destination: `${page}` },
      { source: '/hop', destination: '/far/hop?via=hop' },
      { source: '/far/:path*', destination: `${far}/app/:path*` },
      { source: '/nowhere', destination: 'http://127.0.0.1:9/' },
    ],
    afterFiles: [],
    fallback: [{ source: '/:path*', destination: `${to}/fallback/:path*` }],
  }),
  experimental: { caseSensitiveRoutes: process.env.CASE === '1', clientParamParsingOrigins: ['^http://127'], proxyTimeout: Number(process.env.SILENCE ?? 30_000) },
};
