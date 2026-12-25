#!/usr/bin/env node
// Oracle: runs the parts of the image optimizer of Next.js that decide something, and prints
// what each says: about requests, types, names and the sizes of results.
// usage: node compat/oracle/image-rules.mjs <fixture-dir>
//
// This is the reference for the rules in crates/next-rs-image and crates/next-rs-host. The questions are
// in <fixture-dir>/input.json; the output is the golden <fixture-dir>/expected.images.json
// (scripts/oracle.sh regen). Never edit it by hand.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { parse } from 'node:querystring';
import { imageSettings } from '../../packages/adapter/index.mjs';

const require = createRequire(import.meta.url);
const arg = process.argv[2];
if (!arg || arg === 'help' || arg === '--help') {
  console.error('usage: node compat/oracle/image-rules.mjs <fixture-dir>');
  process.exit(arg ? 0 : 2);
}
console.warn = () => {};
const { ImageOptimizerCache, sendResponse } = require('next/dist/server/image-optimizer');
const { imageConfigDefault } = require('next/dist/shared/lib/image-config');
const { defaultConfig } = require('next/dist/server/config-shared');
const { detectContentType } = require('next/dist/server/image-optimizer/detect-content-type');
const { getMaxAge } = require('next/dist/server/image-optimizer/get-max-age');
const { isPrivateIp } = require('next/dist/server/is-private-ip');
const { getContentType, getExtension } = require('next/dist/server/serve-static');
const isAnimated = require('next/dist/compiled/is-animated');
const { makeRe } = require('next/dist/compiled/picomatch');

const input = JSON.parse(readFileSync(join(arg, 'input.json'), 'utf8'));

/** The patterns as `writeImagesManifest` of the build writes them. */
function manifest({ localPatterns, remotePatterns }) {
  const path = (p) => makeRe(p.pathname ?? '**', { dot: true }).source;
  return {
    localPatterns: localPatterns?.map((p) => ({ pathname: path(p), search: p.search })),
    remotePatterns: remotePatterns.map((p) => ({ protocol: p.protocol, hostname: makeRe(p.hostname).source, port: p.port, pathname: path(p), search: p.search })),
  };
}

const params = input.params.map(({ config, basePath = '', requests }) => {
  const nextConfig = { basePath, images: { ...imageConfigDefault, ...config }, experimental: defaultConfig.experimental };
  const results = requests.map(([query, accept]) => {
    let result;
    try {
      const { sizes, minimumCacheTTL, ...rest } = ImageOptimizerCache.validateParams({ headers: accept === undefined ? {} : { accept } }, parse(query), nextConfig, false);
      result = rest;
    } catch (e) {
      result = { throws: e.name };
    }
    return { query, accept, ...result };
  });
  return { basePath, settings: imageSettings(nextConfig, manifest(nextConfig.images)), results };
});

const types = await Promise.all(input.types.map(async (hex) => {
  const type = await detectContentType(Buffer.from(hex, 'hex')).catch(() => null);
  return { hex, type };
}));

/** The headers of an answer with the image at `url`. */
const answers = input.answers.map(({ url, type, disposition = 'attachment' }) => {
  const headers = {};
  const res = { setHeader: (k, v) => (headers[k.toLowerCase()] = String(v)), end() {} };
  const extension = getExtension(type);
  sendResponse({ headers: {} }, res, url, extension, Buffer.from('x'), 'e', false, 'MISS', { ...imageConfigDefault, contentDispositionType: disposition }, 60, false);
  return { url, type, disposition, extension, back: getContentType(extension), contentDisposition: headers['content-disposition'] };
});

// The size of the result, for a source of one color in each format that has an own way to shrink.
const sharp = require('sharp');
const { optimizeImage } = require('next/dist/server/image-optimizer/sharp');
const kinds = { png: 'image/png', jpg: 'image/jpeg', webp: 'image/webp' };
const sizes = await Promise.all(input.sizes.map(async ([width, height, to, orientation]) => {
  const plain = sharp({ create: { width, height, channels: 3, background: '#48c' } }).withMetadata({ orientation });
  const results = await Promise.all(Object.entries(kinds).map(async ([kind, contentType]) => {
    const buffer = await plain.clone().toFormat(kind).toBuffer();
    const made = await sharp(await optimizeImage({ buffer, contentType, quality: 75, width: to, maxInputPixels: 1e6, timeoutInSeconds: 60 })).metadata();
    return [kind, { source: buffer.toString('base64'), size: [made.width, made.height] }];
  }));
  return { width, height, to, orientation, ...Object.fromEntries(results) };
}));

const out = {
  oracle: `next@${require('next/package.json').version} image-optimizer`,
  params,
  types,
  animated: input.animated.map((hex) => ({ hex, animated: isAnimated(Buffer.from(hex, 'hex')) })),
  answers,
  maxAge: input.maxAge.map((value) => ({ value, seconds: getMaxAge(value) })),
  sizes,
  addresses: input.addresses.map((address) => ({ address, private: isPrivateIp(address) })),
};
process.stdout.write(`${JSON.stringify(out, null, 1)}\n`);
