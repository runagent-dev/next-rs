export default {
  headers: async () => [
    { source: '/dash', headers: [{ key: 'x-from-config', value: 'yes' }, { key: 'cache-control', value: 'private, max-age=5' }] },
    { source: '/hi.txt', headers: [{ key: 'x-from-config', value: 'file' }] },
  ],
  redirects: async () => [{ source: '/go/:id', destination: '/blog/:id?from=go', permanent: false }],
  rewrites: async () => [
    { source: '/r/:id', destination: '/blog/:id?via=rewrite' },
    { source: '/start', destination: '/docs/a' },
  ],
};
