import assert from 'node:assert/strict';
import { test } from 'node:test';
import { names, toTable, verdict } from './many.mjs';

test('PERF-1 the copies of an app are apart from each other', () => {
  assert.deepEqual(names(['a', 'b'], 2), ['a-1', 'b-1', 'a-2', 'b-2']);
});

test('PERF-1 PERF-2 PERF-7 the verdict compares medians with the limits', () => {
  const results = [
    { system: 'next start', active: 1000, activeFresh: 600 },
    { system: 'next start', active: 3000, activeFresh: 600 },
    { system: 'next start', active: 2000, activeFresh: 400 },
    { system: 'next-rs', active: 400, asleep: 160, wakes: [100, 200] },
    { system: 'next-rs', active: 400, asleep: 170, wakes: [300, 1400] },
  ];
  const rows = verdict(results);
  assert.deepEqual(rows.map((r) => [r.id, Math.round(r.value), r.result]), [['PERF-1', 20, 'goal met'], ['PERF-1', 67, 'missed'], ['PERF-2', 165, 'missed'], ['PERF-7', 1400, 'met']]);
  assert.match(toTable(rows), /\| PERF-7 \| .* \| 1400 ms \(median 250, highest 1400 ms, 4 wakes\) \| ≤ 1500 ms \| ≤ 500 ms \| met \|/);
});
