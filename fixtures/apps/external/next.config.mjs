// UPSTREAM is the address of another server, also when the app runs.
const to = process.env.UPSTREAM;

export default {
  headers: async () => [{ source: '/:path*', headers: [{ key: 'x-config', value: 'yes' }] }],
  rewrites: async () => ({
    beforeFiles: [
      { source: '/up/:path*', destination: `${to}/:path*` },
      { source: '/user/:id', destination: `${to}/by-query?id=:id&own=1` },
      { source: '/fixed/:a/:b*', destination: `${to}/fixed` },
      { source: '/has', has: [{ type: 'query', key: 'name', value: '(?<who>.*)' }], destination: `${to}/hello/:who` },
      { source: '/nowhere', destination: 'http://127.0.0.1:9/' },
    ],
    afterFiles: [],
    fallback: [{ source: '/:path*', destination: `${to}/fallback/:path*` }],
  }),
  experimental: { clientParamParsingOrigins: ['^http://127'], proxyTimeout: Number(process.env.SILENCE ?? 30_000) },
};
