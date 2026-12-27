export default {
  headers: async () => [{ source: '/:path*', headers: [{ key: 'x-config', value: 'yes' }, { key: 'x-both', value: 'config' }] }],
  redirects: async () => [{ source: '/moved', destination: '/dash', permanent: false }],
  rewrites: async () => ({
    beforeFiles: [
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
