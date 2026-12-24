import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cpuList, median, order, percentile, table } from './stats.mjs';

test('PERF-6 percentiles and medians', () => {
  const values = Array.from({ length: 100 }, (_, i) => 100 - i);
  assert.equal(percentile(values, 95), 95);
  assert.equal(percentile([5], 95), 5);
  assert.equal(median([3, 1, 2]), 2);
  assert.equal(median([4, 1, 2, 3]), 2.5);
});

test('PERF-3 a table compares with the first system and shows the spread', () => {
  const results = [
    { app: 'blog', system: 'next start', pss: 100 }, { app: 'blog', system: 'next start', pss: 120 }, { app: 'blog', system: 'next start', pss: 110 },
    { app: 'blog', system: 'next-rs', pss: 55 }, { app: 'static', system: 'next start' },
  ];
  assert.equal(table(results, 'pss', { unit: ' MiB' }).split('\n').at(-1), '| blog | 110 MiB (100–120) | 55 MiB (55–55), 50% |');
});

test('PERF-3 the systems take turns to go first', () => {
  assert.deepEqual([0, 1, 2].map((n) => order(['a', 'b', 'c'], n).join('')), ['abc', 'bca', 'cab']);
});

test('PERF-6 the load stays off the cores of the server', () => {
  assert.deepEqual(['0,12\n', '0-2,8-9', '3'].map(cpuList), [[0, 12], [0, 1, 2, 8, 9], [3]]);
});
