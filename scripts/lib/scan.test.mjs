import assert from 'node:assert/strict';
import { test } from 'node:test';
import { summarizeApp, total } from './scan.mjs';

const r = (kind, rendering, tier, not_native = [], components = { compiled: 0, ordinary: 0 }) => ({
  route: '/', kind, rendering, tier, components, not_native: not_native.map((message) => ({ file: 'a', line: 1, message })),
});
const routes = [
  r('page', 'static', 'original'),
  r('page', 'dynamic', 'compiled', ['imports the npm package `@acme/ui`'], { compiled: 3, ordinary: 1 }),
  r('page', 'dynamic', 'original', ['uses the Edge runtime']),
  r('route', 'dynamic', 'native'),
  r('api', 'dynamic', 'original', ['imports the npm package `zod`', 'imports the npm package `@acme/ui`']),
];

test('CMP-1 the scan counts dynamic routes, and tier 2 over pages only', () => {
  const s = summarizeApp(routes, new Set());
  assert.equal(s.dynamic, 4);
  assert.equal(s.native, 1);
  assert.equal(s.pages, 2);
  assert.equal(s.pagesCompiled, 1);
  assert.deepEqual([s.componentsCompiled, s.components], [3, 4]);
});

test('CMP-1 the best case for tier 3 ignores packages of the same monorepo', () => {
  const s = summarizeApp(routes, new Set(['@acme/ui']));
  assert.equal(s.native, 1);
  assert.equal(s.nativeBestCase, 2);
});

test('CMP-1 the total gives the pooled counts and the median app', () => {
  const app = (dynamic, native, pages, pagesCompiled) => ({
    dynamic, native, nativeBestCase: native, pages, pagesCompiled, components: 0, componentsCompiled: 0,
  });
  const t = total([app(10, 1, 4, 4), app(100, 0, 10, 2), app(2, 2, 0, 0)]);
  assert.equal(t.dynamic, 112);
  assert.equal(t.native, 3);
  assert.equal(t.medianNative, 0.1);
  // An app without dynamic pages has no share.
  assert.equal(t.medianPagesCompiled, 0.6);
});
