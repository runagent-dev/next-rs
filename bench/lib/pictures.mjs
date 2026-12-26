// How near two pictures are, and how large a file would be at a given nearness. Pure. Tests: pictures.test.mjs.

/** The peak signal-to-noise ratio of two buffers of 8-bit samples, in dB. */
export function psnr(a, b) {
  let sum = 0;
  for (let i = 0; i < a.length; i++) sum += (a[i] - b[i]) ** 2;
  return 10 * Math.log10(255 ** 2 / (sum / a.length));
}

/** Structural similarity of the luma of two RGB pictures, over windows of 8x8 at each 4th pixel, in dB: -10 log10(1 - SSIM). */
export function ssim(a, b, width, height) {
  const luma = (rgb) => Float32Array.from({ length: width * height }, (_, i) => 0.299 * rgb[3 * i] + 0.587 * rgb[3 * i + 1] + 0.114 * rgb[3 * i + 2]);
  const [x, y] = [luma(a), luma(b)];
  let [total, windows] = [0, 0];
  for (let top = 0; top + 8 <= height; top += 4) {
    for (let left = 0; left + 8 <= width; left += 4) {
      let [sx, sy, sxx, syy, sxy] = [0, 0, 0, 0, 0];
      for (let row = top; row < top + 8; row++) {
        for (let i = row * width + left; i < row * width + left + 8; i++) {
          sx += x[i];
          sy += y[i];
          sxx += x[i] * x[i];
          syy += y[i] * y[i];
          sxy += x[i] * y[i];
        }
      }
      const [mx, my] = [sx / 64, sy / 64];
      const [vx, vy, covariance] = [sxx / 64 - mx * mx, syy / 64 - my * my, sxy / 64 - mx * my];
      const [c1, c2] = [(0.01 * 255) ** 2, (0.03 * 255) ** 2];
      total += ((2 * mx * my + c1) * (2 * covariance + c2)) / ((mx * mx + my * my + c1) * (vx + vy + c2));
      windows++;
    }
  }
  return -10 * Math.log10(1 - total / windows);
}

/** The size at which `points` ({ size, near }) would be as near as `near`: between the two next to it, on a logarithmic scale. */
export function sizeAt(points, near) {
  const sorted = [...points].sort((a, b) => a.near - b.near);
  const above = sorted.findIndex((p) => p.near >= near);
  const i = Math.max(1, above < 0 ? sorted.length - 1 : above);
  const [low, high] = [sorted[i - 1], sorted[i]];
  return low.size * (high.size / low.size) ** ((near - low.near) / (high.near - low.near));
}

/** The geometric mean, for ratios. */
export const ratio = (all) => Math.exp(all.reduce((sum, one) => sum + Math.log(one), 0) / all.length);
