#!/usr/bin/env node
// Oracle: runs @next/routing (Next.js's own router for adapters) on the requests of one fixture
// and prints what each resolves to.
// usage: node compat/oracle/resolve-routes.mjs <fixture-dir>
//
// This is the reference for crates/next-rs-router. <fixture-dir>/input.json holds the arguments of
// `resolveRoutes` and the requests; the output is the golden <fixture-dir>/expected.resolve.json
// (scripts/oracle.sh regen). Never edit it by hand.
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const require = createRequire(import.meta.url);
const { resolveRoutes } = require('@next/routing');

const arg = process.argv[2];
if (!arg || arg === 'help' || arg === '--help') {
  console.error('usage: node compat/oracle/resolve-routes.mjs <fixture-dir>');
  process.exit(arg ? 0 : 2);
}
const { requests, ...app } = JSON.parse(readFileSync(join(arg, 'input.json'), 'utf8'));
const results = [];
for (const { url, headers = {} } of requests) {
  const r = await resolveRoutes({
    ...app,
    url: new URL(url, 'http://app.test'),
    headers: new Headers(headers),
    requestBody: new ReadableStream(),
    invokeMiddleware: async () => {
      throw new Error('fixtures have no middleware');
    },
  });
  results.push({
    request: { url, headers },
    ...(r.externalRewrite && { externalRewrite: r.externalRewrite.href }),
    ...(r.redirect && { redirect: { url: r.redirect.url.href, status: r.redirect.status } }),
    ...(r.resolvedPathname && {
      resolvedPathname: r.resolvedPathname,
      invocationPathname: r.invocationTarget.pathname,
      query: r.resolvedQuery,
    }),
    ...(r.routeMatches && { routeMatches: r.routeMatches }),
    ...(r.status && { status: r.status }),
    headers: Object.fromEntries(r.resolvedHeaders ?? []),
  });
}
const oracle = `@next/routing@${JSON.parse(readFileSync(join(require.resolve('@next/routing'), '../../package.json'), 'utf8')).version} resolveRoutes`;
process.stdout.write(`${JSON.stringify({ oracle, results }, null, 2)}\n`);
