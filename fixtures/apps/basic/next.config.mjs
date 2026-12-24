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
    ...conditions,
    { source: '/api/item/:id', has: [{ type: 'host', value: 'app.test' }], headers: [{ key: 'x-has-host', value: 'yes' }] },
    { source: '/api/item/:id', has: [{ type: 'query', key: 'either', value: 'a|b' }], headers: [{ key: 'x-has-either', value: 'yes' }] },
    { source: '/api/item/:id', has: [{ type: 'query', key: 'any' }], headers: [{ key: 'x-has-any', value: 'yes' }] },
  ],
  redirects: async () => [
    { source: '/go/:id', destination: '/blog/:id?from=go', permanent: false },
    { source: '/private', missing: [{ type: 'cookie', key: 'session' }], destination: '/dash', permanent: false },
  ],
  rewrites: async () => [
    { source: '/r/:id', destination: '/blog/:id?via=rewrite' },
    { source: '/start', destination: '/docs/a' },
    { source: '/rest/:p*', destination: '/blog/rest' },
    { source: '/maybe/:a?/x', destination: '/blog/maybe' },
    { source: '/ask/:who', destination: '/blog/ask?who=:who' },
    { source: '/one', has: [{ type: 'query', key: 'id', value: '(?<v>.*)' }], destination: '/api/item/:v' },
    { source: '/many', destination: '/blog/many?a=1&a=2&b=3' },
  ],
};
