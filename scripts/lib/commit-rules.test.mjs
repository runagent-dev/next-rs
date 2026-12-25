import { test } from 'node:test';
import assert from 'node:assert/strict';
import { checkCommit, isProductionFile, isTestFile } from './commit-rules.mjs';

const ids = new Set(['CMP-1', 'RTE-1']);
const src = { path: 'crates/next-rs-router/src/lib.rs', added: 'fn f() {}' };
const testFile = { path: 'crates/next-rs-router/tests/match.rs', added: '#[test]' };

test('classifies production and test files', () => {
  assert.ok(isProductionFile('crates/next-rs-analyzer/src/lib.rs'));
  assert.ok(isProductionFile('packages/worker/src/index.ts'));
  assert.ok(!isProductionFile('packages/worker/src/index.test.ts'));
  assert.ok(!isProductionFile('crates/next-rs-analyzer/tests/x.rs'));
  assert.ok(!isProductionFile('scripts/reqs.mjs'));
  assert.ok(isTestFile('fixtures/routes/a/app/page.tsx', ''));
  assert.ok(isTestFile('scripts/lib/x.test.mjs', ''));
  assert.ok(isTestFile('crates/a/src/lib.rs', '+    #[test]\n'.replace('+', '')));
  assert.ok(!isTestFile('crates/a/src/lib.rs', 'fn x() {}'));
});

test('a commit without production code passes', () => {
  assert.deepEqual(checkCommit({ files: [{ path: 'docs/a.md', added: '' }], message: 'docs', ids }), []);
});

test('production code with a test and a requirement ID passes', () => {
  assert.deepEqual(checkCommit({ files: [src, testFile], message: 'Match routes (RTE-1)', ids }), []);
});

test('production code without a test fails', () => {
  const errors = checkCommit({ files: [src], message: 'RTE-1 match', ids });
  assert.equal(errors.length, 1);
  assert.match(errors[0], /without a test change/);
});

test('a unit test added in the same Rust file counts as a test', () => {
  const withUnit = { path: src.path, added: 'fn f() {}\n#[cfg(test)]\nmod tests {}' };
  assert.deepEqual(checkCommit({ files: [withUnit], message: 'RTE-1', ids }), []);
});

test('production code without a known requirement ID fails', () => {
  const errors = checkCommit({ files: [src, testFile], message: 'Match routes (XYZ-9)', ids });
  assert.equal(errors.length, 1);
  assert.match(errors[0], /names no PRD requirement/);
});

test('trailers with a reason waive each rule', () => {
  const message = 'Refactor\n\nNo-Test: pure rename, covered by existing tests\nNo-Requirement: refactor';
  assert.deepEqual(checkCommit({ files: [src], message, ids }), []);
});

test('an empty trailer does not waive a rule', () => {
  assert.equal(checkCommit({ files: [src], message: 'x\n\nNo-Test:\nNo-Requirement:', ids }).length, 2);
});

test('comment lines of the message editor are ignored', () => {
  const errors = checkCommit({ files: [src, testFile], message: 'Change\n# RTE-1', ids });
  assert.equal(errors.length, 1);
});
