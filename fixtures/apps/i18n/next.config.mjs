const slash = process.env.SLASH === '1';
export default {
  poweredByHeader: false,
  basePath: process.env.BASE ?? '',
  trailingSlash: slash,
  assetPrefix: process.env.ASSETS,
  useFileSystemPublicRoutes: process.env.HIDE !== '1',
  i18n: process.env.PLAIN === '1' ? undefined : {
    locales: ['en', 'fr', 'nl-NL', 'nl', 'de'],
    defaultLocale: 'en',
    ...(process.env.DETECT === '0' && { localeDetection: false }),
    domains: [
      { domain: 'site.fr', defaultLocale: 'fr' },
      { domain: 'site.nl', defaultLocale: 'nl-NL', locales: ['nl'], http: true },
    ],
  },
  rewrites: async () => ({
    beforeFiles: [
      { source: '/first', destination: '/about' },
      { source: '/shop/:tenant/:path*', destination: '/any/:path*' },
      { source: '/:locale/rest/:path*', destination: '/api/:path*', locale: false },
    ],
    afterFiles: [
      { source: '/seen/:id', destination: '/post/:id' },
      { source: '/to-live', destination: '/live?from=rule' },
      { source: '/:locale/raw/:id', destination: '/:locale/post/:id', locale: false },
      { source: '/plain', destination: '/fr/about', locale: false },
      { source: '/file', destination: '/x.txt' },
      { source: '/hello', destination: '/api/hello' },
    ],
    fallback: [{ source: '/late/:path*', destination: '/any/:path*' }],
  }),
  redirects: async () => [
    { source: '/old', destination: '/about', permanent: true },
    { source: '/old/:id', destination: '/post/:id', permanent: false },
    { source: '/fr/vieux', destination: '/fr/about', permanent: false, locale: false },
    { source: '/out', destination: 'https://example.com/x', permanent: false },
  ],
  headers: async () => [
    { source: '/about', headers: [{ key: 'x-rule', value: 'about' }] },
    { source: '/post/:id', headers: [{ key: 'x-post', value: ':id' }] },
    { source: '/nl/about', headers: [{ key: 'x-nl', value: 'yes' }], locale: false },
  ],
};
