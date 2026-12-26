export default {
  headers: async () => [{ source: '/:path*', headers: [{ key: 'x-config', value: 'yes' }, { key: 'x-both', value: 'config' }] }],
  redirects: async () => [{ source: '/moved', destination: '/dash', permanent: false }],
  rewrites: async () => ({
    beforeFiles: [{ source: '/before', destination: '/dash?from=before' }],
    afterFiles: [{ source: '/after', destination: '/dash?from=after' }],
    fallback: [],
  }),
};
