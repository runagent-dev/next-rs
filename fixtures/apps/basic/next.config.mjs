export default {
  headers: async () => [
    { source: '/dash', headers: [{ key: 'x-from-config', value: 'yes' }, { key: 'cache-control', value: 'private, max-age=5' }] },
    { source: '/hi.txt', headers: [{ key: 'x-from-config', value: 'file' }] },
    { source: '/nope.png', headers: [{ key: 'x-from-config', value: 'missing' }] },
    { source: '/docs/a', headers: [{ key: 'x-from-config', value: 'page' }] },
  ],
  redirects: async () => [{ source: '/go/:id', destination: '/blog/:id?from=go', permanent: false }],
  rewrites: async () => [
    { source: '/r/:id', destination: '/blog/:id?via=rewrite' },
    { source: '/start', destination: '/docs/a' },
    { source: '/many', destination: '/blog/many?a=1&a=2&b=3' },
  ],
};
