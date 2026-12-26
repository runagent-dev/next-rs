import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cargoPackages, judge, npmPackages } from './audit.mjs';

const danger = { id: 'RUSTSEC-1', aliases: ['CVE-1', 'GHSA-1'], summary: 'reads too far', affected: [{}] };

test('SEC-10 the crates of a lock file, without ours', () => {
  const lock = 'version = 4\n\n[[package]]\nname = "next-rs-image"\nversion = "0.0.0"\ndependencies = [\n "gif",\n]\n\n[[package]]\nname = "gif"\nversion = "0.14.2"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "ab"\n';
  assert.deepEqual(cargoPackages(lock), [{ ecosystem: 'crates.io', name: 'gif', version: '0.14.2' }]);
});

test('SEC-10 the packages of an npm lock file', () => {
  const packages = {
    '': { name: 'ours', version: '0.0.0' },
    'node_modules/next': { version: '16.5.3' },
    'node_modules/@img/sharp': { version: '0.34.5' },
    'node_modules/next/node_modules/postcss': { version: '8.4.31' },
    'node_modules/other': { name: 'real', version: '1.0.0' },
    'node_modules/linked': { link: true, resolved: '../linked' },
    'node_modules/@img/again/node_modules/@img/sharp': { version: '0.34.5' },
  };
  assert.deepEqual(npmPackages(JSON.stringify({ lockfileVersion: 3, packages })), [
    { ecosystem: 'npm', name: 'next', version: '16.5.3' },
    { ecosystem: 'npm', name: '@img/sharp', version: '0.34.5' },
    { ecosystem: 'npm', name: 'postcss', version: '8.4.31' },
    { ecosystem: 'npm', name: 'real', version: '1.0.0' },
  ]);
  assert.throws(() => npmPackages('{"lockfileVersion":1}'), /lockfileVersion/);
});

test('SEC-10 a known vulnerability is a problem, once', () => {
  const twin = { id: 'GHSA-1', aliases: ['CVE-1'], summary: 'the same' };
  const { problems, notes } = judge([{ name: 'gif', version: '1.0.0', advisories: [danger, twin] }], []);
  assert.deepEqual([problems, notes], [['gif 1.0.0: RUSTSEC-1 reads too far'], []]);
});

test('SEC-10 what is withdrawn or only unmaintained is a note', () => {
  const old = { id: 'RUSTSEC-2', summary: 'unmaintained', affected: [{ database_specific: { informational: 'unmaintained' } }] };
  const wrong = { ...danger, withdrawn: '2026-01-01T00:00:00Z' };
  const { problems, notes } = judge([{ name: 'a', version: '1.0.0', advisories: [old, wrong] }], []);
  assert.deepEqual([problems.length, notes.length], [0, 2]);
});

test('SEC-10 a withdrawn advisory does not hide its twin', () => {
  const withdrawn = { id: 'GHSA-1', aliases: ['CVE-1'], withdrawn: '2026-01-01T00:00:00Z' };
  assert.equal(judge([{ name: 'gif', version: '1.0.0', advisories: [withdrawn, danger] }], []).problems.length, 1);
});

test('SEC-10 a crate without a maintainer can have a vulnerability too', () => {
  const unmaintained = { id: 'RUSTSEC-1', aliases: ['CVE-1'], affected: [{ database_specific: { informational: 'unmaintained' } }] };
  assert.equal(judge([{ name: 'gif', version: '1.0.0', advisories: [unmaintained, { id: 'GHSA-1', aliases: ['CVE-1'] }] }], []).problems.length, 1);
});

test('SEC-10 a crate that nobody can look up is an error', () => {
  const lock = '[[package]]\nname = "fork"\nversion = "1.0.0"\nsource = "git+https://example.com/fork#ab"\n';
  assert.throws(() => cargoPackages(lock), /fork/);
  assert.throws(() => cargoPackages(lock.replace('git+https://example.com/fork#ab', 'registry+https://crates.example.com/index')), /fork/);
  const packages = { 'node_modules/fork': { version: '1.0.0', resolved: 'git+ssh://git@example.com/fork.git#ab' } };
  assert.throws(() => npmPackages(JSON.stringify({ packages })), /fork/);
});

test('SEC-10 code that is unsound is a problem', () => {
  const unsound = { id: 'RUSTSEC-3', summary: 'unsound', affected: [{ database_specific: { informational: 'unsound' } }] };
  assert.equal(judge([{ name: 'a', version: '1.0.0', advisories: [unsound] }], []).problems.length, 1);
});

test('SEC-10 an exception needs a reason and a vulnerability', () => {
  const packages = [{ name: 'gif', version: '1.0.0', advisories: [danger] }];
  assert.deepEqual(judge(packages, [{ id: 'CVE-1', reason: 'we never call it' }]).problems, []);
  assert.deepEqual(judge(packages, [{ id: 'CVE-1', reason: '' }]).problems, ['the exception for CVE-1 has no reason']);
  assert.deepEqual(judge([], [{ id: 'CVE-1', reason: 'old' }]).problems, ['the exception for CVE-1 is not needed any more']);
});
