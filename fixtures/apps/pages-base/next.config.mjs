export default {
  basePath: '/base',
  trailingSlash: true,
  poweredByHeader: false,
  rewrites: async () => [{ source: '/home/:who', destination: '/?who=:who' }],
  redirects: async () => [{ source: '/old', destination: '/about', permanent: true }],
};
