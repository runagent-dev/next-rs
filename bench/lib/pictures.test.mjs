import assert from 'node:assert/strict';
import { test } from 'node:test';
import { psnr, ratio, sizeAt, ssim } from './pictures.mjs';

const near = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-3, `${actual} is not ${expected}`);

test('CAC-7 the nearness of two pictures', () => {
  // A difference of 5 in each sample: 10 log10(255² / 25).
  const [a, b] = [new Uint8Array(16 * 16 * 3).fill(100), new Uint8Array(16 * 16 * 3).fill(105)];
  near(psnr(a, b), 34.1514);
  // Without texture only the means count: (2·100·105 + c1) / (100² + 105² + c1).
  const similarity = (21000 + 6.5025) / (21025 + 6.5025);
  assert.ok(Math.abs(ssim(a, b, 16, 16) - -10 * Math.log10(1 - similarity)) < 0.01);
  // The same mean, but the texture of one is gone.
  const checks = Uint8Array.from({ length: 16 * 16 * 3 }, (_, i) => (Math.floor(i / 3) % 2 ? 150 : 50));
  assert.ok(ssim(checks, a, 16, 16) < 0.2);
});

test('CAC-7 the size of a file at the nearness of another', () => {
  const points = [{ size: 400, near: 40 }, { size: 100, near: 36 }];
  near(sizeAt(points, 36), 100);
  near(sizeAt(points, 38), 200);
  near(sizeAt(points, 42), 800);
  near(ratio([0.5, 2]), 1);
});
