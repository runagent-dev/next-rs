import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  coverage,
  idsInName,
  parseCargoList,
  parseNodeTestTitles,
  parseRequirements,
} from './requirements.mjs';

const TABLE = `
| ID | Priority | Requirement | Accepted when |
| --- | --- | --- | --- |
| RTE-1 | P0 | Match static routes | Results equal |
| CMP-1 | R | Report routes | 20 apps |
| PERF-12 | Compiled renderer CPU | <= 50% | <= 25% |
| Not | an | id | row |
`;

test('reads requirement rows with and without a priority', () => {
  const reqs = parseRequirements(TABLE);
  assert.deepEqual([...reqs.keys()], ['RTE-1', 'CMP-1', 'PERF-12']);
  assert.equal(reqs.get('RTE-1').priority, 'P0');
  assert.equal(reqs.get('CMP-1').priority, 'R');
  assert.equal(reqs.get('PERF-12').priority, undefined);
  assert.equal(reqs.get('PERF-12').text, 'Compiled renderer CPU');
});

test('reads the real PRD', () => {
  const prd = readFileSync(new URL('../../docs/prd.md', import.meta.url), 'utf8');
  const reqs = parseRequirements(prd);
  for (const id of ['BLD-1', 'RTE-9', 'CAC-7', 'APP-8', 'RUN-5', 'CMP-7', 'OBS-5', 'SEC-10', 'PERF-12']) {
    assert.ok(reqs.has(id), id);
  }
  // Removed with Phase 7 (docs/decisions/0002-drop-native-routes.md).
  for (const id of ['NAT-1', 'PERF-13']) assert.ok(!reqs.has(id), id);
});

test('finds IDs in Rust and JS test names, without prefix collisions', () => {
  const p = ['CMP', 'RTE', 'PERF'];
  assert.deepEqual(idsInName('tests::cmp_1_routes_app_basic', p), ['CMP-1']);
  assert.deepEqual(idsInName('RTE-1 matches catch-all', p), ['RTE-1']);
  assert.deepEqual(idsInName('cmp_12_x', p), ['CMP-12']);
  assert.deepEqual(idsInName('rte_1_and_cmp_1', p), ['RTE-1', 'CMP-1']);
  assert.deepEqual(idsInName('xcmp_1', p), []);
  assert.deepEqual(idsInName('no id here', p), []);
});

test('parses cargo --list output', () => {
  const out = 'tests::a: test\nb_c: test\n\n3 tests, 0 benchmarks\nsome::bench: benchmark\n';
  assert.deepEqual(parseCargoList(out), ['tests::a', 'b_c']);
});

test('parses node:test titles', () => {
  const src = `test('one', () => {});\nit("two \\"q\\"", ...);\ndescribe(\`three\`, () => {});`;
  assert.deepEqual(parseNodeTestTitles(src), ['one', 'two \\"q\\"', 'three']);
});

test('coverage counts tests per requirement and reports unknown IDs', () => {
  const reqs = parseRequirements(TABLE);
  const { rows, unknown } = coverage(reqs, ['cmp_1_a', 'cmp_1_b', 'rte_7_missing']);
  assert.deepEqual(rows.find((r) => r.id === 'CMP-1').tests, ['cmp_1_a', 'cmp_1_b']);
  assert.deepEqual(rows.find((r) => r.id === 'RTE-1').tests, []);
  assert.deepEqual(unknown, [{ name: 'rte_7_missing', id: 'RTE-7' }]);
});
