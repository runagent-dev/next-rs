export default {
  basePath: '/base',
  trailingSlash: true,
  poweredByHeader: false,
  rewrites: async () => [
    { source: '/home/:who', destination: '/?who=:who' },
    { source: '/p/:a', destination: '/post/:a' },
    { source: '/k/:a', destination: '/kept/:a' },
    { source: '/o/:a*', destination: '/any/:a*' },
  ],
  redirects: async () => [{ source: '/old', destination: '/about', permanent: true }],
};
