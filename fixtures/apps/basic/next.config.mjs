const kinds = { query: 'q', header: 'x-role', cookie: 'role' };
/** For each kind of condition a header that says whether it holds, and one that says the opposite. */
const conditions = Object.entries(kinds).flatMap(([type, key]) => ['has', 'missing'].map((when) => (
  { source: '/api/item/:id', [when]: [{ type, key, value: 'admin' }], headers: [{ key: `x-${when}-${type}`, value: 'yes' }] }
)));

export default {
  headers: async () => [
    { source: '/dash', headers: [{ key: 'x-from-config', value: 'yes' }, { key: 'cache-control', value: 'private, max-age=5' }] },
    { source: '/hi.txt', headers: [{ key: 'x-from-config', value: 'file' }] },
    { source: '/nope.png', headers: [{ key: 'x-from-config', value: 'missing' }] },
    { source: '/docs/a', headers: [{ key: 'x-from-config', value: 'page' }] },
    { source: '/go/:id', headers: [{ key: 'x-from-config', value: 'redirect' }] },
    // Of what a route handler and next.config both set, next.config wins.
    ...['/favicon.ico', '/robots.txt', '/api/static'].map((source) => ({ source, headers: [{ key: 'cache-control', value: 'max-age=1234' }, { key: 'content-type', value: 'text/x-config' }, { key: 'vary', value: 'x-config' }] })),
    ...conditions,
    { source: '/:path(dash|docs/a|hi.txt|legacy)', headers: [{ key: 'Set-Cookie', value: 'first=1' }] },
    { source: '/:path(dash|docs/a|hi.txt|legacy)', headers: [{ key: 'Set-Cookie', value: 'second=2' }] },
    // Of what the server and next.config both set.
    { source: '/:path*', has: [{ type: 'header', key: 'x-own-cache' }], headers: [{ key: 'cache-control', value: 'max-age=77' }, { key: 'vary', value: 'x-own' }] },
    { source: '/preload', headers: [{ key: 'Link', value: '<https://cdn.test>; rel=preconnect' }] },
    { source: '/api/item/:id', missing: [{ type: 'header', key: 'x-forwarded-host' }], headers: [{ key: 'x-no-proxy', value: 'yes' }] },
    { source: '/api/item/:id', has: [{ type: 'host', value: 'app.test' }], headers: [{ key: 'x-has-host', value: 'yes' }] },
    { source: '/api/item/:id', has: [{ type: 'query', key: 'either', value: 'a|b' }], headers: [{ key: 'x-has-either', value: 'yes' }] },
    { source: '/api/item/:id', has: [{ type: 'query', key: 'any' }], headers: [{ key: 'x-has-any', value: 'yes' }] },
  ],
  redirects: async () => [
    { source: '/go/:id', destination: '/blog/:id?from=go', permanent: false },
    { source: '/private', missing: [{ type: 'cookie', key: 'session' }], destination: '/dash', permanent: false },
    // What a client writes must not become the host.
    { source: '/en:rest(.*)', destination: '/:rest', permanent: false },
    { source: '/login', has: [{ type: 'query', key: 'next', value: '(?<next>.+)' }], destination: '/:next', permanent: false },
    { source: '/letters/:a', destination: '/café d/:a?q=1#日本', permanent: false },
    { source: '/letters', destination: '/日本', permanent: true },
    { source: '/letters-in-query', destination: '/dash?q=é', permanent: false },
    { source: '/tenant', has: [{ type: 'query', key: 'tenant', value: '(?<tenant>.*)' }], destination: 'https://:tenant.example.com/', permanent: false },
    { source: '/search/:q', destination: '/find?q=:q', permanent: false },
    { source: '/out/:q', destination: 'https://example.com?q=:q&b=a%20b#:q', permanent: false },
    { source: '/secure', has: [{ type: 'header', key: 'x-forwarded-proto', value: 'http' }], destination: 'https://example.com/secure', permanent: true },
    // Not for the assets of the page that it leads to.
    { source: '/:path*', has: [{ type: 'header', key: 'x-maintenance' }], destination: '/plain', permanent: false },
  ],
  rewrites: async () => [
    { source: '/r/:id', destination: '/blog/:id?via=rewrite' },
    { source: '/start', destination: '/docs/a' },
    { source: '/to-photo', destination: '/photo' },
    { source: '/rest/:p*', destination: '/blog/rest' },
    { source: '/maybe/:a?/x', destination: '/blog/maybe' },
    { source: '/ask/:who', destination: '/blog/ask?who=:who' },
    { source: '/one', has: [{ type: 'query', key: 'id', value: '(?<v>.*)' }], destination: '/api/item/:v' },
    // Keys that are not names for a parameter.
    { source: '/by-user', has: [{ type: 'header', key: 'x-user' }], destination: '/blog/by-user' },
    { source: '/by-user/own', has: [{ type: 'header', key: 'X-User' }], destination: '/blog/own?xuser=me' },
    { source: '/by-user/of/:id', has: [{ type: 'header', key: 'x-user' }], destination: '/blog/:id' },
    { source: '/by-query', has: [{ type: 'query', key: 'user1' }], destination: '/blog/by-query' },
    { source: '/many', destination: '/blog/many?a=1&a=2&b=3' },
  ],
};
