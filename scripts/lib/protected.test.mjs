import { test } from 'node:test';
import assert from 'node:assert/strict';
import { accept, compare, lostReports, normalizeJest, summarize } from './protected.mjs';

const jest = {
  testResults: [
    {
      name: '/home/x/nextjs/test/e2e/a/a.test.ts',
      assertionResults: [
        { fullName: 'a works', status: 'passed' },
        { fullName: 'a breaks', status: 'failed' },
        { fullName: 'a later', status: 'pending' },
      ],
    },
    {
      // A suite that failed before any test ran (build error) has no assertions.
      name: '/home/x/nextjs/test/e2e/b/b.test.ts',
      status: 'failed',
      message: 'Custom deploy script failed',
      assertionResults: [],
    },
  ],
};

test('normalizes jest JSON to suite-relative test records', () => {
  const tests = normalizeJest([jest], '/home/x/nextjs');
  assert.deepEqual(tests, [
    { suite: 'test/e2e/a/a.test.ts', name: 'a breaks', status: 'failed' },
    { suite: 'test/e2e/a/a.test.ts', name: 'a later', status: 'skipped' },
    { suite: 'test/e2e/a/a.test.ts', name: 'a works', status: 'passed' },
    { suite: 'test/e2e/b/b.test.ts', name: '(suite)', status: 'failed' },
  ]);
});

test('a test retried in a later shard keeps its best status', () => {
  const retry = { testResults: [{ name: '/r/test/e2e/a/a.test.ts', assertionResults: [{ fullName: 'a breaks', status: 'passed' }] }] };
  const tests = normalizeJest([jest, { testResults: [{ ...jest.testResults[0], name: '/r/test/e2e/a/a.test.ts' }] }, retry], ['/home/x/nextjs', '/r']);
  assert.equal(tests.find((t) => t.name === 'a breaks').status, 'passed');
});

test('summarizes counts', () => {
  const s = summarize(normalizeJest([jest], '/home/x/nextjs'));
  assert.deepEqual(s, { total: 4, passed: 1, failed: 2, skipped: 1, suites: 2 });
});

test('compare reports lost passes, and new passes do not pay for them', () => {
  const protectedSet = ['test/e2e/a/a.test.ts > a works', 'test/e2e/a/a.test.ts > gone', 'test/e2e/c.test.ts > c'];
  const tests = [
    { suite: 'test/e2e/a/a.test.ts', name: 'a works', status: 'failed' },
    { suite: 'test/e2e/a/a.test.ts', name: 'new', status: 'passed' },
    { suite: 'test/e2e/c.test.ts', name: 'c', status: 'passed' },
  ];
  const r = compare(protectedSet, tests);
  assert.deepEqual(r.lost, ['test/e2e/a/a.test.ts > a works']);
  assert.deepEqual(r.missing, ['test/e2e/a/a.test.ts > gone']);
  assert.deepEqual(r.newPasses, ['test/e2e/a/a.test.ts > new']);
  assert.equal(r.ok, false);
});

test('compare is ok when every protected test passes', () => {
  const r = compare(['s > t'], [{ suite: 's', name: 't', status: 'passed' }]);
  assert.equal(r.ok, true);
});

test('accept only adds, keeps order stable and never removes', () => {
  const next = accept(['s > b'], [
    { suite: 's', name: 'a', status: 'passed' },
    { suite: 's', name: 'b', status: 'failed' },
  ]);
  assert.deepEqual(next, ['s > a', 's > b']);
});

test('a partial run checks only the protected tests of the suites it ran', () => {
  const protectedSet = ['a.test.ts > x', 'b.test.ts > y'];
  const tests = [{ suite: 'a.test.ts', name: 'x', status: 'passed' }];
  assert.equal(compare(protectedSet, tests).ok, false);
  const r = compare(protectedSet, tests, { partial: true });
  assert.equal(r.ok, true);
  assert.deepEqual(r.missing, []);
});

test('a test file that ran without a report is not forgotten', () => {
  const log = ['Starting test/e2e/a/a.test.ts retry 0/2', 'Starting test/e2e/b.test.ts retry 0/2', 'Starting test/e2e/b.test.ts retry 1/2', '  Starting something else retry 0/2'].join('\n');
  assert.deepEqual(lostReports(log, ['test__e2e__b.test.ts.results.json']), ['test/e2e/a/a.test.ts']);
  assert.deepEqual(lostReports(log, ['test__e2e__a__a.test.ts.results.json', 'test__e2e__b.test.ts.results.json']), []);
});
