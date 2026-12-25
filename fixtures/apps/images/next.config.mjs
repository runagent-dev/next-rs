// compat/server/images.test.mjs makes the images and builds the app twice: with and without LOCAL.
export default {
  images: {
    formats: ['image/avif', 'image/webp'],
    remotePatterns: [{ protocol: 'http', hostname: '127.0.0.1', pathname: '/ok/**' }, { protocol: 'https', hostname: 'localhost' }, { protocol: 'http', hostname: 'localhost' }, { protocol: 'http', hostname: 'no-such-host.invalid' }],
    localPatterns: [{ pathname: '/**' }],
    minimumCacheTTL: 60,
    qualities: [1, 50, 75],
    maximumResponseBody: 3_000_000,
    dangerouslyAllowLocalIP: Boolean(process.env.LOCAL),
    dangerouslyAllowSVG: Boolean(process.env.LOCAL),
    contentDispositionType: process.env.LOCAL ? 'inline' : 'attachment',
  },
  headers: async () => [
    { source: '/_next/image', headers: [{ key: 'x-from-config', value: 'image' }, { key: 'cache-control', value: 'max-age=1' }, { key: 'vary', value: 'x-config' }] },
    { source: '/photo.jpg', headers: [{ key: 'cache-control', value: 'public, max-age=900' }] },
  ],
  redirects: async () => [{ source: '/moved.jpg', destination: '/photo.jpg', permanent: true }],
  rewrites: async () => [
    { source: '/other.jpg', destination: '/photo.jpg' },
    { source: '/short/:w', destination: '/_next/image?url=/photo.jpg&w=:w&q=75' },
  ],
};
