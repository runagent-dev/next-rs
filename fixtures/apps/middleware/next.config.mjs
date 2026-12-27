export default {
  headers: async () => [{ source: '/:path*', headers: [{ key: 'x-config', value: 'yes' }, { key: 'x-both', value: 'config' }] }],
  redirects: async () => [{ source: '/moved', destination: '/dash', permanent: false }],
  rewrites: async () => ({
    beforeFiles: [
      // Tabs of an older build.
      { source: '/_next/data/kept/:path*', destination: `/_next/data/${process.env.BUILD_NAME ?? 'none'}/:path*` },
      { source: '/_next/data/moved/:path*', destination: '/dash?old=:path*' },
      { source: '/_next/data/api/:path*', destination: '/api/echo' },
      { source: '/_next/data/again/:path*', destination: '/_next/data/older/:path*' },
      { source: '/one', has: [{ type: 'query', key: 'tag' }], destination: '/dash?own=:tag' },
      { source: '/before', destination: '/dash?from=before' },
      { source: '/by-host', has: [{ type: 'host', value: 'localhost' }], destination: '/dash?from=host' },
      { source: '/by-host', destination: '/dash?from=nowhere' },
      { source: '/by-cookie', has: [{ type: 'cookie', key: 'bucket', value: '(?<name>.+)' }], destination: '/dash?bucket=:name' },
      { source: '/by-cookie', missing: [{ type: 'cookie', key: 'bucket' }], destination: '/dash?bucket=none' },
    ],
    afterFiles: [{ source: '/one-after', has: [{ type: 'query', key: 'tag' }], destination: '/dash?own=:tag' }, { source: '/after', destination: '/dash?from=after' }],
    fallback: [],
  }),
};
