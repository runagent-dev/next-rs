export default {
  cacheComponents: true,
  headers: async () => [{ source: '/two', headers: [{ key: 'cache-control', value: 'public, max-age=7' }] }],
};
