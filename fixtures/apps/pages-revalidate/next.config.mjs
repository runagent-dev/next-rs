export default {
  headers: async () => [{ source: '/:path*', has: [{ type: 'header', key: 'x-own-cache' }], headers: [{ key: 'cache-control', value: 'max-age=77' }] }],
};
