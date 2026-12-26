export default {
  headers: async () => [{ source: '/:path*', headers: [{ key: 'x-config', value: 'yes' }, { key: 'x-both', value: 'config' }] }],
  redirects: async () => [{ source: '/moved', destination: '/dash', permanent: false }],
  rewrites: async () => ({
    beforeFiles: [
      { source: '/before', destination: '/dash?from=before' },
      { source: '/by-host', has: [{ type: 'host', value: 'localhost' }], destination: '/dash?from=host' },
      { source: '/by-host', destination: '/dash?from=nowhere' },
    ],
    afterFiles: [{ source: '/after', destination: '/dash?from=after' }],
    fallback: [],
  }),
};
