// `/_next/image` against the real thing: the same requests to `next start` and to next-rs.
//
// Our encoders are not those of sharp, so the bytes of an optimized image differ, and with them the ETag. The
// test decodes both images and compares what they show. Everything else must be equal.
import assert from 'node:assert/strict';
import { execFile, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createServer as createSecureServer } from 'node:https';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { brotliCompressSync, constants, crc32, deflateRawSync, deflateSync, gzipSync } from 'node:zlib';
import { after, before, test } from 'node:test';
import { binary, build, cleanup, fetchRaw, nextRs, nextStart, root, skip, workers } from './harness.mjs';

const require = createRequire(join(root, 'compat/oracle/package.json'));
const sharp = skip ? undefined : require('sharp');

/** Smooth areas, edges and texture, so that a wrong picture cannot look right. */
async function photo(width, height, { alpha = false } = {}) {
  const channels = alpha ? 4 : 3;
  const data = Buffer.alloc(width * height * channels);
  for (let y = 0, i = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const [u, v] = [x / width, y / height];
      const inside = (u - 0.3) ** 2 + (v - 0.4) ** 2 < 0.04;
      data[i++] = inside ? 230 : 255 * u;
      data[i++] = inside ? 40 : 255 * v;
      data[i++] = 128 + 100 * Math.sin(20 * u) * Math.cos(14 * v);
      if (alpha) data[i++] = u > 0.7 ? 0 : 255 * Math.min(1, 1.4 - v);
    }
  }
  return sharp(data, { raw: { width, height, channels } });
}

const files = {};
async function prepare(dir) {
  const [plain, alpha] = [await photo(800, 600), await photo(400, 300, { alpha: true })];
  Object.assign(files, {
    'photo.jpg': await plain.clone().jpeg({ quality: 92 }).toBuffer(),
    'photo.webp': await plain.clone().webp({ quality: 92 }).toBuffer(),
    'photo.avif': await plain.clone().avif({ quality: 70 }).toBuffer(),
    'photo.gif': await plain.clone().resize(200).gif().toBuffer(),
    'alpha.png': await alpha.clone().png().toBuffer(),
    'alpha.webp': await alpha.clone().webp({ quality: 90 }).toBuffer(),
    'gray.png': await plain.clone().grayscale().png().toBuffer(),
    'deep.png': await plain.clone().toColourspace('rgb16').png().toBuffer(),
    'cmyk.jpg': await plain.clone().toColourspace('cmyk').jpeg({ quality: 92 }).toBuffer(),
    'p3.jpg': await plain.clone().withIccProfile('p3').jpeg({ quality: 92 }).toBuffer(),
    'progressive.jpg': await plain.clone().jpeg({ progressive: true, chromaSubsampling: '4:4:4' }).toBuffer(),
    // Arithmetic coding, which sharp reads and does not write.
    'arithmetic.jpg': readFileSync(join(root, 'fixtures/images/arithmetic.jpg')),
    'huge.jpg': await plain.clone().resize(4000).jpeg().toBuffer(),
    'small.png': await (await photo(20, 10)).png().toBuffer(),
    // More than a million pixels, and only three colors, one in each third column.
    'stripes.png': await sharp(Buffer.from(Array.from({ length: 1200 * 900 }, (_, i) => [[255, 0, 0], [0, 255, 0], [0, 0, 255]][i % 3]).flat()), { raw: { width: 1200, height: 900, channels: 3 } }).png().toBuffer(),
    'animated.webp': await sharp(await Promise.all([1, 2].map(async (n) => (await photo(60 * n, 60)).resize(60, 60).png().toBuffer())), { join: { animated: true } }).webp().toBuffer(),
    'animated.gif': await sharp(await Promise.all([1, 2].map(async (n) => (await photo(60 * n, 60)).resize(60, 60).png().toBuffer())), { join: { animated: true } }).gif().toBuffer(),
    'picture.svg': Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><rect width="9" height="9"/></svg>'),
    'paper.pdf': Buffer.from('%PDF-1.6\n<svg width="100" height="100"/>'),
    'app.ico': Buffer.concat([Buffer.from([0, 0, 1, 0]), Buffer.alloc(60)]),
    'picture.bmp': Buffer.concat([Buffer.from('BM'), Buffer.alloc(60)]),
    'text.txt': Buffer.from('hello'),
    'é ü.png': await (await photo(100, 80)).png().toBuffer(),
  });
  for (let n = 2; n <= 8; n++) files[`turned-${n}.jpg`] = await plain.clone().withMetadata({ orientation: n }).jpeg({ quality: 92 }).toBuffer();
  // Two blocks of EXIF data, as some tools leave them: the first one counts.
  const exif = (n) => {
    const data = files[`turned-${n}.jpg`];
    const at = data.indexOf('Exif\0\0') - 4;
    return [at, data.subarray(at, at + 2 + data.readUInt16BE(at + 2))];
  };
  const [end, first] = exif(6);
  files['twice.jpg'] = Buffer.concat([files['turned-6.jpg'].subarray(0, end + first.length), exif(3)[1], files['turned-6.jpg'].subarray(end + first.length)]);
  // A frame that does not fill the screen, and one that is larger.
  const frame = await plain.clone().resize(100, 70).gif().toBuffer();
  const screen = (width, height, left, top) => {
    const gif = Buffer.from(frame);
    const at = 13 + 3 * 2 ** ((gif[10] & 7) + 1);
    gif.writeUInt16LE(width, 6);
    gif.writeUInt16LE(height, 8);
    const image = gif.indexOf(Buffer.from([0x2c, 0, 0, 0, 0, 100, 0, 70, 0]), at);
    gif.writeUInt16LE(left, image + 1);
    gif.writeUInt16LE(top, image + 3);
    return gif;
  };
  files['offset.gif'] = screen(120, 90, 10, 10);
  files['beyond.gif'] = screen(60, 40, 30, 20);
  files['screenless.gif'] = screen(0, 0, 0, 0);
  // The size of an old monitor, which does not count.
  files['monitor.gif'] = screen(640, 480, 0, 0);
  // Says that its colors are HDR (PQ), which sharp ignores: in the place of a color profile.
  files['pq.avif'] = await plain.clone().withIccProfile('p3').avif({ quality: 70 }).toBuffer();
  files['pq.avif'].write('nclx\x00\x09\x00\x10\x00\x06\x80', files['pq.avif'].indexOf('colrrICC') + 4, 'latin1');
  const lines = Array.from({ length: 30 }, (_, n) => `<text x="9" y="${20 * n + 16}" font-family="sans-serif" font-size="13" fill="${['#000', '#c00', '#04c'][n % 3]}">Settings, reports and 1234567890 invoices for the quick brown fox ${n}</text>`);
  files['text.png'] = await sharp(Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="640" height="600"><rect width="640" height="600" fill="#fff"/>${lines.join('')}</svg>`)).png().toBuffer();
  files['cut.jpg'] = files['photo.jpg'].subarray(0, 9000);
  files['cut.png'] = files['alpha.png'].subarray(0, 9000);
  files['head.png'] = files['alpha.png'].subarray(0, 20);
  // 100000 pixels wide, says the header.
  files['wide.png'] = Buffer.from(files['small.png']);
  files['wide.png'].writeUInt32BE(100_000, 16);
  files['wide.png'].writeUInt32BE(crc32(files['wide.png'].subarray(12, 29)), 29);
  mkdirSync(join(dir, 'public'), { recursive: true });
  mkdirSync(join(dir, 'data'), { recursive: true });
  mkdirSync(join(dir, 'app/static'), { recursive: true });
  for (const [name, data] of Object.entries(files)) writeFileSync(join(dir, 'public', name), data);
  for (const file of ['data/photo.png', 'app/static/photo.png']) writeFileSync(join(dir, file), files['alpha.png']);
}

/** Another server, and what it saw. */
const remote = { seen: [], tag: '"one"', picture: 'photo.jpg', fail: false };
const answers = {
  '/ok/photo.jpg': (res) => res.writeHead(200, { 'content-type': 'image/jpeg' }).end(files['photo.jpg']),
  '/ok/aged.jpg': (res) => res.writeHead(200, { 'cache-control': 'max-age=4321', etag: '"t"' }).end(files['photo.jpg']),
  '/ok/gzip.jpg': (res) => res.writeHead(200, { 'content-encoding': 'gzip' }).end(gzipSync(files['photo.jpg'])),
  '/ok/br.jpg': (res) => res.writeHead(200, { 'content-encoding': 'br' }).end(brotliCompressSync(files['photo.jpg'])),
  '/ok/deflate.jpg': (res) => res.writeHead(200, { 'content-encoding': 'deflate' }).end(deflateSync(files['photo.jpg'])),
  '/ok/raw.jpg': (res) => res.writeHead(200, { 'content-encoding': 'deflate' }).end(deflateRawSync(files['photo.jpg'])),
  '/ok/twice.jpg': (res) => res.writeHead(200, { 'content-encoding': 'gzip, br' }).end(brotliCompressSync(gzipSync(files['photo.jpg']))),
  '/ok/many.jpg': (res) => res.writeHead(200, { 'content-encoding': 'gzip, gzip, gzip, gzip, gzip, gzip' }).end('x'),
  '/ok/unknown.jpg': (res) => res.writeHead(200, { 'content-encoding': 'zstd' }).end(files['photo.jpg']),
  '/ok/bomb.jpg': (res) => res.writeHead(200, { 'content-encoding': 'gzip' }).end(gzipSync(Buffer.alloc(20_000_000))),
  // What comes after the end does not count. For gzip, only zeros may come.
  '/ok/ended.jpg': (res) => res.writeHead(200, { 'content-encoding': 'deflate, br' }).end(brotliCompressSync(Buffer.concat([deflateSync(files['photo.jpg']), Buffer.from('more')]))),
  '/ok/padded.jpg': (res) => res.writeHead(200, { 'content-encoding': 'gzip' }).end(Buffer.concat([gzipSync(files['photo.jpg']), Buffer.alloc(16)])),
  '/ok/junk.jpg': (res) => res.writeHead(200, { 'content-encoding': 'gzip' }).end(Buffer.concat([gzipSync(files['photo.jpg']), Buffer.from('more')])),
  '/ok/window.jpg': (res) => res.writeHead(200, { 'content-encoding': 'br' }).end(brotliCompressSync(files['photo.jpg'], { params: { [constants.BROTLI_PARAM_LARGE_WINDOW]: 1, [constants.BROTLI_PARAM_LGWIN]: 28 } })),
  // Empty blocks: 400 MB between the encodings, and nothing at the end.
  '/ok/hollow.jpg': (res) => res.writeHead(200, { 'content-encoding': 'deflate, gzip, gzip' }).end(remote.hollow),
  '/ok/headers.jpg': (res) => { for (let n = 0; n < 150; n++) res.setHeader(`x-${n}`, 'x'); res.writeHead(200).end(files['photo.jpg']); },
  '/ok/large.jpg': (res) => res.writeHead(200).end(Buffer.alloc(3_000_001, 'x')),
  '/ok/empty.jpg': (res) => res.writeHead(200).end(),
  '/ok/gone.jpg': (res) => res.writeHead(410).end('gone'),
  '/ok/teapot.jpg': (res) => res.writeHead(300).end('x'),
  '/ok/page.jpg': (res) => res.writeHead(200, { 'content-type': 'image/png' }).end('<html>no</html>'),
  '/ok/moved.jpg': (res) => res.writeHead(302, { location: '/ok/photo.jpg' }).end('x'),
  // Only the first address must match a pattern.
  '/ok/elsewhere.jpg': (res) => res.writeHead(302, { location: '/other/photo.jpg' }).end('x'),
  '/other/photo.jpg': (res) => res.writeHead(200).end(files['photo.jpg']),
  '/ok/loop.jpg': (res) => res.writeHead(302, { location: '/ok/loop.jpg' }).end(),
  '/ok/scheme.jpg': (res) => res.writeHead(302, { location: 'file:///etc/passwd' }).end(),
  '/ok/nowhere.jpg': (res) => res.writeHead(302).end(),
  '/ok/blank.jpg': (res) => res.writeHead(302, { location: '' }).end(),
  '/ok/cut.jpg': (res) => { res.writeHead(200, { 'content-length': '99999' }); res.write('x'); setTimeout(() => res.destroy(), 50); },
  '/ok/changes.jpg': (res) => (remote.fail ? res.writeHead(500).end() : res.writeHead(200, { etag: remote.tag }).end(files[remote.picture])),
};
for (let n = 1; n <= 4; n++) answers[`/ok/hop${n}.jpg`] = (res) => res.writeHead(302, { location: n === 1 ? '/ok/photo.jpg' : `/ok/hop${n - 1}.jpg` }).end();

let apps;
let base;
let secure;
const env = { LOCAL: '1' };
before(async () => {
  if (skip) return;
  // Made here: it takes this process seconds, in which it answers nobody, and the test would count them.
  remote.hollow = gzipSync(gzipSync(Buffer.alloc(400_000_000, Buffer.from([0, 0, 0, 255, 255])), { level: 1 }));
  const answer = (req, res) => {
    remote.seen.push([req.url, req.headers]);
    answers[req.url]?.(res);
    // `/ok/slow.jpg` gets no answer.
  };
  const keys = mkdtempSync(join(tmpdir(), 'next-rs-keys-'));
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes', '-days', '2', '-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost', '-addext', 'basicConstraints=critical,CA:FALSE', '-keyout', 'key.pem', '-out', 'cert.pem'], { cwd: keys, stdio: 'ignore' });
  const [key, cert] = ['key.pem', 'cert.pem'].map((name) => readFileSync(join(keys, name)));
  const listening = [createServer(answer), createSecureServer({ key, cert }, answer)];
  await Promise.all(listening.map((server) => new Promise((resolve) => server.listen(0, '127.0.0.1', resolve).unref())));
  remote.stop = () => {
    for (const server of listening) { server.closeAllConnections(); server.close(); }
    rmSync(keys, { recursive: true });
  };
  base = `http://127.0.0.1:${listening[0].address().port}`;
  secure = `https://localhost:${listening[1].address().port}`;
  const trust = { NODE_EXTRA_CA_CERTS: join(keys, 'cert.pem') };
  const [open, closed] = await Promise.all([build('fixtures/apps/images', { prepare, env }), build('fixtures/apps/images', { prepare })]);
  apps = { open: { dir: open, servers: await Promise.all([nextStart(open, { env: { ...env, ...trust } }), nextRs(open, { env: trust })]) }, closed: { dir: closed, servers: await Promise.all([nextStart(closed), nextRs(closed)]) } };
}, { timeout: 180_000 });
after(async () => {
  if (process.env.DEBUG) for (const { servers } of Object.values(apps ?? {})) for (const s of servers) console.error(s.log);
  remote.stop?.();
  await cleanup();
});

const image = (url, { w = 640, q = 75 } = {}) => `/_next/image?url=${encodeURIComponent(url)}&w=${w}&q=${q}`;

/** How far apart two pictures are, as PSNR in dB. Transparent pixels have no color. */
async function likeness(a, b) {
  const raw = (data) => sharp(data).ensureAlpha().toColourspace('srgb').raw().toBuffer({ resolveWithObject: true });
  const [x, y] = await Promise.all([raw(a), raw(b)]);
  assert.deepEqual([x.info.width, x.info.height], [y.info.width, y.info.height], 'the size of the picture');
  let sum = 0;
  for (let i = 0; i < x.data.length; i += 4) {
    for (let c = 0; c < 3; c++) sum += ((x.data[i + c] * x.data[i + 3] - y.data[i + c] * y.data[i + 3]) / 255) ** 2;
    sum += (x.data[i + 3] - y.data[i + 3]) ** 2;
  }
  return 10 * Math.log10((255 ** 2 * x.data.length) / Math.max(sum, 1));
}

const IGNORED = ['date', 'connection', 'keep-alive', 'transfer-encoding'];
/** The answers of both servers must be equal, but for the encoder. Gives them back. */
async function same(app, path, options = {}, { optimized = false } = {}) {
  const [theirs, ours] = await Promise.all(apps[app].servers.map((s) => fetchRaw(s, path, options)));
  const shown = (r) => {
    const headers = Object.fromEntries(Object.entries(r.headers).filter(([k]) => !IGNORED.includes(k)));
    // A text says how long it is, or comes in chunks.
    if (r.status >= 400) delete headers['content-length'];
    if (optimized) for (const name of ['etag', 'content-length']) headers[name] &&= 'some';
    return { status: r.status, headers, ...(!optimized && { body: r.raw.length < 500 ? r.body : `${r.raw.length} bytes` }) };
  };
  assert.deepEqual(shown(ours), shown(theirs));
  if (!optimized) assert.ok(ours.raw.equals(theirs.raw), 'the bytes');
  return { theirs, ours };
}

/** How near both answers come to `source` in the same size without a loss. */
async function losses(source, theirs, ours) {
  const { width } = await sharp(theirs).metadata();
  const truth = await sharp(source).rotate().resize(width).png().toBuffer();
  return Promise.all([theirs, ours].map((data) => likeness(data, truth)));
}

/**
 * Like `same`, for an image that both servers optimize. Two lossy pictures can be further from each other than
 * each is from the truth. So below `db`, ours may be at most `behind` dB further from `source` than that of sharp.
 */
async function sameImage(app, path, options, { db = 30, size = 1.35, slack = 400, source, behind = 0.5 } = {}) {
  const { theirs, ours } = await same(app, path, options, { optimized: true });
  assert.equal(ours.status, 200, ours.body);
  const db2 = await likeness(ours.raw, theirs.raw);
  if (db2 < db) {
    assert.ok(source, `the pictures differ: ${db2.toFixed(1)} dB`);
    const [loss, own] = await losses(source, theirs.raw, ours.raw);
    assert.ok(own >= loss - behind, `the pictures differ: ${db2.toFixed(1)} dB; ${own.toFixed(1)} dB from the source, and ${loss.toFixed(1)} from next start`);
  }
  assert.ok(ours.raw.length <= theirs.raw.length * size + slack, `${ours.raw.length} bytes, and ${theirs.raw.length} from next start`);
  return ours;
}

const accepts = { avif: { accept: 'image/avif,image/webp,*/*' }, webp: { accept: 'image/webp,*/*' }, none: {} };

test('CAC-7 images of every kind, as every browser wants them', { skip, timeout: 120_000 }, async (t) => {
  const names = ['photo.jpg', 'photo.webp', 'photo.avif', 'photo.gif', 'alpha.png', 'alpha.webp', 'gray.png', 'deep.png', 'cmyk.jpg', 'p3.jpg', 'progressive.jpg', 'arithmetic.jpg', 'small.png', 'twice.jpg', 'offset.gif', 'beyond.gif', 'screenless.gif', 'monitor.gif', 'pq.avif'];
  // Reviewed difference: in an AVIF of this pattern of colors, ours keeps 4 dB more, and takes 60% more bytes.
  const larger = { 'arithmetic.jpg': { size: 1.6 } };
  await Promise.all(names.flatMap((name) => Object.entries(accepts).map(([kind, headers]) => t.test(`${name} for ${kind}`, async () => {
    await sameImage('open', image(`/${name}`, { w: 256 }), { headers }, { source: files[name], ...larger[name] });
  }))));
});

test('CAC-7 the picture stands upright', { skip }, async (t) => {
  await Promise.all([2, 3, 4, 5, 6, 7, 8].map((n) => t.test(`orientation ${n}`, async () => {
    const ours = await sameImage('open', image(`/turned-${n}.jpg`, { w: 256 }), { headers: accepts.webp });
    const { orientation, exif } = await sharp(ours.raw).metadata();
    assert.deepEqual([orientation, exif], [undefined, undefined]);
  })));
});

test('CAC-7 sizes and qualities', { skip }, async () => {
  for (const [w, q] of [[640, 1], [640, 50], [1080, 75], [3840, 75], [32, 75]]) await sameImage('open', image('/photo.jpg', { w, q }), { headers: accepts.webp });
  // Without a format, it is a JPEG.
  await sameImage('open', image('/photo.jpg', { q: 1 }));
  await sameImage('open', image('/stripes.png', { w: 1200 }));
  // Reviewed difference: the AVIF encoder of sharp has tools for text, and ours has none: more
  // bytes for a picture that is a little worse. Both are easy to read.
  await sameImage('open', image('/text.png', { q: 50 }), { headers: accepts.avif }, { source: files['text.png'], behind: 3.5, size: 1.45 });
  // An encoder that is too slow for this size would leave the original.
  // Reviewed difference: such a smooth picture gets 2 dB more from ours, and half as many bytes again.
  // On a machine without processor time for it, ours sends the original and says to ask again after 10 seconds
  // (`is_busy`). An encoder that had the time and was too slow says 60, and fails here.
  for (let n = 1; ; n++) {
    const path = image(`/huge.jpg?${n}`, { w: 3840, q: 50 });
    try {
      await sameImage('open', path, { headers: accepts.avif }, { size: 1.6 });
      break;
    } catch (error) {
      const { headers } = await fetchRaw(apps.open.servers[1], path, { headers: accepts.avif });
      if (n === 4 || !/max-age=10\b/.test(headers['cache-control'][0])) throw error;
    }
  }
});

test('CAC-7 what is not optimized comes as it is', { skip }, async (t) => {
  for (const name of ['animated.webp', 'animated.gif', 'picture.svg', 'app.ico', 'picture.bmp', 'cut.png', 'head.png', 'wide.png']) {
    await t.test(name, () => same('open', image(`/${name}`), { headers: accepts.webp }));
  }
});

test('CAC-7 what is refused', { skip }, async (t) => {
  const paths = [
    image('/text.txt'), image('/paper.pdf'), image('/none.png'), image('/_next/image'), image('/photo.jpg', { w: 7 }), image('/photo.jpg', { q: 7 }), '/_next/image', '/_next/image?url=/photo.jpg', image('ftp://a.test/a'),
    ...['text', 'empty', 'missing', 'broken', 'throws', 'relative', 'protocol', 'self', 'loop', 'blank'].map((kind) => image(`/img/${kind}`)),
    ...['large', 'empty', 'gone', 'teapot', 'page', 'loop', 'scheme', 'nowhere', 'blank', 'hop4', 'many', 'bomb', 'cut', 'junk', 'window'].map((name) => image(`${base}/ok/${name}.jpg`)),
    image(`${base}/other/photo.jpg`), image('http://no-such-host.invalid/a.png'), image('http://localhost:1/a.png'),
  ];
  for (const path of paths) await t.test(path, () => same('open', path, { headers: accepts.webp }));
  // `fetchInternalImage` means to answer 413, but the error of `MockedResponse.write` never reaches it: `next start`
  // logs an unhandled rejection, and the client waits for ever.
  await t.test('a large image of the app', async () => {
    const { status, body } = await fetchRaw(apps.open.servers[1], image('/img/large'));
    assert.deepEqual([status, body], [413, '"url" parameter is valid but internal response is invalid']);
  });
  await t.test('SVG without permission', () => same('closed', image('/picture.svg')));
});

test('CAC-7 methods, and conditional requests', { skip }, async (t) => {
  const path = image('/photo.jpg');
  await sameImage('open', path, {});
  await t.test('HEAD', () => same('open', path, { method: 'HEAD' }, { optimized: true }));
  // A kept image comes for every method. The file itself refuses them.
  for (const method of ['POST', 'PUT', 'OPTIONS', 'DELETE']) {
    await t.test(method, async () => {
      const { ours } = await same('open', path, { method }, { optimized: true });
      assert.deepEqual([ours.status, ours.headers['x-nextjs-cache']], [200, ['HIT']]);
      const refused = await Promise.all(apps.open.servers.map((s) => fetchRaw(s, image(`/photo.jpg?${method}`), { method })));
      // Reviewed difference: the file says 405 (400 to OPTIONS), also in `next start`. For the image `next start` makes that 500.
      assert.deepEqual(refused.map((r) => [r.status, r.body]), [500, method === 'OPTIONS' ? 400 : 405].map((status) => [status, '"url" parameter is valid but internal response is invalid']));
    });
  }
  for (const server of apps.open.servers) {
    const first = await fetchRaw(server, path);
    const etag = first.headers.etag[0];
    assert.equal(first.headers['x-nextjs-cache'][0], 'HIT');
    for (const [value, status] of [[etag, 304], [`W/${etag}`, 304], [`"${etag}"`, 200], [`"a", ${etag}`, 304], ['"other"', 200], ['*', 304]]) {
      const again = await fetchRaw(server, path, { headers: { 'if-none-match': value } });
      assert.equal(again.status, status, value);
      if (status === 304) assert.deepEqual([again.headers.etag[0], again.headers.vary, again.headers['content-type']], [etag, ['Accept'], undefined]);
    }
  }
});

test('CAC-7 unusual requests', { skip }, async (t) => {
  const accept = (value) => ({ headers: { accept: value } });
  const [etag] = (await same('open', image('/animated.gif'))).ours.headers.etag;
  for (const [name, path, options] of [
    ['a quality of zero', image('/photo.jpg'), accept('image/webp;q=0')],
    ['capitals', image('/photo.jpg'), accept('IMAGE/WEBP')],
    ['any image', image('/photo.jpg'), accept('image/*')],
    ['a wish in two lines', image('/photo.jpg'), accept(['image/webp;q=0.4', 'image/avif'])],
    ['a wish that is no number', image('/photo.jpg'), accept('image/webp;q=abc')],
    ['zeros', image('/photo.jpg', { w: '0640', q: '075' }), {}],
    ['a hash', image('/photo.jpg#x'), {}],
    ['a longer way', image('/x/../photo.jpg'), {}],
    ['a range', image('/photo.jpg'), { headers: { range: 'bytes=0-9' } }],
  ]) await t.test(name, () => sameImage('open', path, options));
  for (const [name, path, options] of [
    ['a fresh copy', image('/animated.gif'), { headers: { 'if-none-match': etag, 'cache-control': 'no-cache' } }],
    ['the copy of the client', image('/animated.gif'), { headers: { 'if-none-match': etag } }],
    ['a date', image('/animated.gif'), { headers: { 'if-modified-since': new Date().toUTCString() } }],
    ['a compressed bitmap', image('/picture.bmp'), { headers: { 'accept-encoding': 'gzip' } }],
    ['a hidden recursion', '/_next/image?url=/_next%252Fimage&w=640&q=75', {}],
    ['a backslash', image('/\\evil.test/a.png'), {}],
    ['a wrong number', image('/photo.jpg', { w: 99999999999999999999999 }), {}],
    ['a list', `${image('/photo.jpg')}&q=50`, {}],
  ]) await t.test(name, () => same('open', path, options));
});

test('CAC-7 the address of the optimizer goes through the rules of next.config', { skip }, async () => {
  for (const path of ['/short/640', '/_next/image/', `/_next/image/?url=/photo.jpg&w=640&q=75`, '/_next/image/x', '/_next/images']) {
    const [theirs, ours] = await Promise.all(apps.open.servers.map((s) => fetchRaw(s, path)));
    assert.deepEqual([ours.status, ours.headers['content-type'], ours.headers.location], [theirs.status, theirs.headers['content-type'], theirs.headers.location], path);
  }
  await sameImage('open', image('/other.jpg'), {});
  await sameImage('open', image('/moved.jpg'), {});
  await sameImage('open', image('/é ü.png'), {});
  await sameImage('open', image('/photo.jpg?v=1'), {});
});

test('CAC-7 images that the app makes', { skip }, async () => {
  for (const kind of ['png', 'liar', 'aged', 'tagged', 'local', 'headers', `remote?to=${base}/ok/photo.jpg`, `remote?to=${base}/other/photo.jpg`]) {
    await sameImage('open', image(`/img/${kind}`), { headers: { ...accepts.webp, cookie: 'secret=1', authorization: 'Basic eA==' } });
  }
});

test('CAC-7 an image of the app is for everybody, as in next start', { skip }, async () => {
  for (const server of apps.open.servers) {
    const ask = (localAddress, name = '') => fetchRaw(server, image(`/img/visitor${name}`), { localAddress });
    const [first, second] = [await ask('127.0.0.1'), await ask('127.0.0.2')];
    // The second one alone would get another picture.
    assert.ok(!(await ask('127.0.0.2', '?alone')).raw.equals(first.raw));
    assert.deepEqual([first, second].map((r) => r.headers['x-nextjs-cache'][0]), ['MISS', 'HIT']);
    assert.ok(second.raw.equals(first.raw));
    assert.match(second.headers['cache-control'][0], /^public/);
  }
});

test('CAC-7 images of other servers', { skip }, async (t) => {
  for (const name of ['photo', 'aged', 'gzip', 'br', 'deflate', 'raw', 'twice', 'moved', 'elsewhere', 'hop3', 'unknown', 'ended', 'padded', 'headers']) {
    await t.test(name, () => sameImage('open', image(`${base}/ok/${name}.jpg`), { headers: { ...accepts.webp, cookie: 'secret=1', authorization: 'Basic eA==' } }));
  }
  const seen = remote.seen.filter(([url]) => url === '/ok/photo.jpg').map(([, headers]) => headers);
  assert.ok(seen.length >= 2);
  for (const headers of seen) {
    const { connection, ...rest } = headers;
    assert.deepEqual(rest, { accept: '*/*', 'accept-language': '*', 'sec-fetch-mode': 'cors', 'user-agent': 'node', 'accept-encoding': 'gzip, deflate', host: base.slice(7) }, connection);
  }
});

test('SEC-7 images over TLS, only from a server that proves its name', { skip }, async () => {
  for (const name of ['photo', 'br', 'moved']) await sameImage('open', image(`${secure}/ok/${name}.jpg`), { headers: accepts.webp });
  const [, headers] = remote.seen.findLast(([url]) => url === '/ok/br.jpg');
  assert.equal(headers['accept-encoding'], 'br, gzip, deflate');
  // The certificate is for `localhost`.
  await same('open', image(`${secure.replace('localhost', '127.0.0.1')}/ok/photo.jpg`));
  await same('open', image(`/img/remote?to=${secure.replace('localhost', '127.0.0.1')}/ok/photo.jpg`));
});

test('CAC-7 a server that does not answer', { skip, timeout: 30_000 }, () => same('open', image(`${base}/ok/slow.jpg`)));

test('SEC-7 a source that is made to do harm does not stop the others', { skip }, async () => {
  const [, server] = apps.open.servers;
  const slow = Array.from({ length: 40 }, (_, n) => fetchRaw(server, image(`${base}/ok/slow.jpg?${n}`)));
  const stop = new AbortController();
  const endless = Array.from({ length: 20 }, (_, n) => fetchRaw(server, image(`/img/endless?${n}`), { signal: stop.signal }).catch(() => {}));
  const hollow = fetchRaw(server, image(`${base}/ok/hollow.jpg`));
  await new Promise((resolve) => setTimeout(resolve, 300));
  const start = performance.now();
  const others = await Promise.all([fetchRaw(server, '/photo.jpg'), fetchRaw(server, image('/photo.jpg?others')), fetchRaw(server, image(`${base}/ok/photo.jpg`, { w: 828 }))]);
  const time = performance.now() - start;
  assert.deepEqual(others.map((r) => r.status), [200, 200, 200]);
  assert.ok(time < 3000, `${time} ms`);
  assert.equal((await hollow).status, 413);
  stop.abort();
  await Promise.all([...slow, ...endless]);
});

/** The process that makes an image for a server. */
async function maker(server) {
  for (const end = Date.now() + 10_000; Date.now() < end; ) {
    const pid = await new Promise((resolve) => execFile('pgrep', ['-P', String(server.child.pid), '-f', 'optimize-image'], (_, out) => resolve(out.trim().split('\n')[0])));
    if (pid) return Number(pid);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error(`no process makes an image:\n${server.log}`);
}

test('CAC-7 an image is made also when the machine is too busy for it', { skip, timeout: 40_000 }, async () => {
  const [, server] = apps.open.servers;
  // The largest width takes 22 s of processor time, and this process gives way to all others: a small busy machine
  // then needs longer than this test has. This one takes 5 s.
  const answer = fetchRaw(server, image('/huge.jpg?busy', { w: 1080 }), { headers: accepts.avif });
  const pid = await maker(server);
  // Longer than `imgOptTimeoutInSeconds`, without any processor time.
  process.kill(pid, 'SIGSTOP');
  await new Promise((resolve) => setTimeout(resolve, 8000));
  process.kill(pid, 'SIGCONT');
  assert.equal((await answer).headers['content-type'][0], 'image/avif');
});

test('SEC-7 an image that takes too much processor time is given up', { skip, timeout: 60_000 }, async () => {
  const tile = await sharp({ create: { width: 480, height: 480, channels: 3, background: '#888', noise: { type: 'gaussian', mean: 128, sigma: 60 } } }).png().toBuffer();
  const noise = await sharp({ create: { width: 3840, height: 5760, channels: 3, background: '#888' } }).composite([{ input: tile, tile: true }]).jpeg().toBuffer();
  // For WebP the limit is 2 s, and this image needs more than twice that. For AVIF it is 6 s (`processor_seconds`), and
  // the process gives way to all others: a small busy machine then needs longer than this test has.
  const program = execFile(binary, ['optimize-image', 'jpeg', 'webp', '3840', '75', '0', 'true', '1', '1'], { encoding: 'buffer', maxBuffer: 1 << 28 });
  program.stdin.on('error', () => {}).end(noise);
  assert.deepEqual(await once(program, 'exit'), [null, 'SIGXCPU']);
});

test('SEC-7 the process of an image may do nothing but make it', { skip: skip || process.platform !== 'linux', timeout: 60_000 }, async () => {
  const program = execFile(binary, ['optimize-image', 'jpeg', 'avif', '3840', '75', '0', 'true', '7', '4'], { encoding: 'buffer', maxBuffer: 1 << 28 });
  program.stdin.end(files['huge.jpg']);
  const ended = once(program, 'exit');
  // The threads of the encoder start late.
  const tasks = () => readdirSync(`/proc/${program.pid}/task`);
  while (program.exitCode === null && tasks().length < 2) await new Promise((resolve) => setTimeout(resolve, 5));
  program.kill('SIGSTOP');
  const threads = tasks().map((id) => readFileSync(`/proc/${program.pid}/task/${id}/status`, 'utf8'));
  program.kill('SIGCONT');
  assert.ok(threads.length > 1);
  // 2 is SECCOMP_MODE_FILTER.
  assert.deepEqual(threads.map((status) => /^NoNewPrivs:\t(\d)\nSeccomp:\t(\d)/m.exec(status)?.slice(1)), threads.map(() => ['1', '2']));
  assert.deepEqual(await ended, [0, null]);
});

test('SEC-7 a limit of processor time that the server has counts for its images too', { skip, timeout: 60_000 }, async () => {
  await Promise.all(['ulimit -St 1', 'ulimit -St 1; ulimit -Ht 2'].map(async (limit) => {
    const program = execFile('bash', ['-c', `${limit}; exec "$0" "$@"`, binary, 'optimize-image', 'jpeg', 'avif', '3840', '75', '0', 'true', '7', '1'], { encoding: 'buffer', maxBuffer: 1 << 28 });
    program.stdin.on('error', () => {}).end(files['huge.jpg']);
    assert.deepEqual(await once(program, 'exit'), [null, 'SIGXCPU'], limit);
  }));
});

test('CAC-7 an image whose process someone ends is made again soon', { skip, timeout: 20_000 }, async () => {
  const [, server] = apps.open.servers;
  const answer = fetchRaw(server, image('/huge.jpg', { w: 3840 }), { headers: accepts.avif });
  process.kill(await maker(server), 'SIGTERM');
  const { headers, raw } = await answer;
  assert.deepEqual([headers['cache-control'][0], raw.equals(files['huge.jpg'])], ['public, max-age=10, must-revalidate', true]);
});

test('RUN-2 CAC-7 an image that nobody waits for does not hold the server', { skip, timeout: 20_000 }, async () => {
  const server = await nextRs(apps.open.dir);
  await fetchRaw(server, image('/img/never'), { signal: AbortSignal.timeout(700) }).catch(() => {});
  const start = performance.now();
  const ended = once(server.child, 'exit');
  server.child.kill('SIGTERM');
  await ended;
  assert.ok(performance.now() - start < 5000);
});

test('SEC-7 no image from a private address', { skip }, async (t) => {
  const count = remote.seen.length;
  const port = base.split(':').pop();
  // By number, by name, and after a redirect.
  for (const url of [`${base}/ok/photo.jpg`, `http://localhost:${port}/ok/photo.jpg`, `/img/remote?to=${base}/ok/photo.jpg`, `/img/remote?to=http://[::ffff:127.0.0.1]:${port}/ok/photo.jpg`, `/img/remote?to=http://169.254.169.254/latest/meta-data`]) {
    await t.test(url, () => same('closed', image(url)));
  }
  assert.equal(remote.seen.length, count, 'nobody asked the server');
});

test('CAC-7 an image is made once, and kept', { skip }, async () => {
  const [theirs, ours] = apps.open.servers;
  for (const server of [theirs, ours]) {
    const path = image(`/img/count?${server === ours ? 'ours' : 'theirs'}`);
    const before = Number((await fetchRaw(server, '/img/counted')).body);
    const all = await Promise.all(Array.from({ length: 20 }, () => fetchRaw(server, path)));
    assert.deepEqual([...new Set(all.map((r) => `${r.status} ${r.headers.etag} ${r.headers['x-nextjs-cache']}`))].length, 1);
    assert.equal(all[0].headers['x-nextjs-cache'][0], 'MISS');
    assert.equal((await fetchRaw(server, path)).headers['x-nextjs-cache'][0], 'HIT');
    assert.equal(Number((await fetchRaw(server, '/img/counted')).body), before + 1);
  }
});

/** Makes the images that a server keeps look older. */
function age(dir, ms) {
  const folder = join(dir, '.next-rs/cache/images');
  for (const name of readdirSync(folder)) {
    const file = join(folder, name);
    const data = readFileSync(file);
    const end = data.indexOf('\n');
    const head = JSON.parse(data.subarray(0, end));
    writeFileSync(file, Buffer.concat([Buffer.from(JSON.stringify({ ...head, expireAt: head.expireAt - ms })), data.subarray(end)]));
  }
}

test('CAC-7 an old image comes at once, and a new one is made', { skip, timeout: 30_000 }, async () => {
  const { dir, servers: [, server] } = apps.open;
  const path = image(`${base}/ok/changes.jpg`);
  const asked = () => remote.seen.filter(([url]) => url === '/ok/changes.jpg').length;
  const get = async () => (await fetchRaw(server, path)).headers;
  /** Waits, but not for ever: the timeout of a test does not end its loops. */
  const wait = async (look) => {
    for (const end = Date.now() + 8000; Date.now() < end; ) {
      const found = await look();
      if (found) return found;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    throw new Error('it never came');
  };
  const until = (count) => wait(() => asked() >= count);
  const fresh = () => wait(async () => { const headers = await get(); return headers['x-nextjs-cache'][0] === 'HIT' && headers; });
  const first = await get();
  assert.equal(first['x-nextjs-cache'][0], 'MISS');
  const start = asked();
  age(dir, 61_000);
  const old = await get();
  assert.deepEqual([old['x-nextjs-cache'][0], old.etag], ['STALE', first.etag]);
  await until(start + 1);
  assert.deepEqual((await fresh()).etag, first.etag);
  // Now it is another picture.
  Object.assign(remote, { tag: '"two"', picture: 'turned-3.jpg' });
  age(dir, 61_000);
  assert.deepEqual((await get()).etag, first.etag);
  await until(start + 2);
  const second = await fresh();
  assert.notDeepEqual(second.etag, first.etag);
  // The other server fails: the old image stays.
  remote.fail = true;
  age(dir, 61_000);
  assert.equal((await get())['x-nextjs-cache'][0], 'STALE');
  await until(start + 3);
  const kept = await fresh();
  assert.deepEqual([kept.etag, kept['cache-control'][0]], [second.etag, 'public, max-age=30, must-revalidate']);
  remote.fail = false;
});

test('SEC-7 an SVG that is kept does not come any more without permission', { skip }, async () => {
  const { dir } = apps.open;
  const path = image('/picture.svg?kept');
  assert.equal((await fetchRaw(apps.open.servers[1], path)).status, 200);
  const file = join(dir, '.next-rs/next-rs-manifest.json');
  const manifest = readFileSync(file, 'utf8');
  assert.match(manifest, /"allowSvg": ?true/);
  writeFileSync(file, manifest.replace(/"allowSvg": ?true/, '"allowSvg":false'));
  try {
    const server = await nextRs(dir);
    assert.equal((await fetchRaw(server, path)).status, 400);
  } finally {
    writeFileSync(file, manifest);
  }
});

test('CAC-7 an image needs no worker, and stays after a restart', { skip }, async () => {
  const { dir, servers: [theirs] } = apps.closed;
  const html = (await fetchRaw(theirs, '/')).body;
  const [, media] = html.match(/url=(%2F_next%2Fstatic%2Fmedia[^&]+)/);
  const path = `/_next/image?url=${media}&w=640&q=75`;
  const ours = await sameImage('closed', path, { headers: accepts.avif });
  assert.equal(ours.headers['cache-control'][0], 'public, max-age=315360000, immutable');
  const server = await nextRs(dir);
  const again = await fetchRaw(server, path, { headers: accepts.avif });
  assert.deepEqual([again.headers['x-nextjs-cache'][0], again.headers.etag, again.raw.equals(ours.raw)], ['HIT', ours.headers.etag, true]);
  assert.equal((await fetchRaw(server, image('/photo.jpg', { w: 828 }))).status, 200);
  assert.deepEqual(await workers(server), []);
});
