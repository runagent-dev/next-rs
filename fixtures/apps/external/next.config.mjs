// UPSTREAM is the address of another server, also when the app runs.
const to = process.env.UPSTREAM;
// The same server by a name that `clientParamParsingOrigins` does not have.
const far = to?.replace('127.0.0.1', 'localhost');

export default {
  headers: async () => [{ source: '/:path*', headers: [{ key: 'x-config', value: 'yes' }] }],
  redirects: async () => [
    { source: '/docs/:path*', destination: '/guide/:path*', permanent: false },
    { source: '/docs-in/:path*', destination: '/guide/:path*/all', permanent: false },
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
      { source: '/hop', destination: '/far/hop?via=hop' },
      { source: '/far/:path*', destination: `${far}/app/:path*` },
      { source: '/nowhere', destination: 'http://127.0.0.1:9/' },
    ],
    afterFiles: [],
    fallback: [{ source: '/:path*', destination: `${to}/fallback/:path*` }],
  }),
  experimental: { clientParamParsingOrigins: ['^http://127'], proxyTimeout: Number(process.env.SILENCE ?? 30_000) },
};
