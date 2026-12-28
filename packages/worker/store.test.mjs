import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { NO_REDIS, openStore, testing } from './store.mjs';

const roundTrip = (entry) => testing.unpack(Buffer.concat(testing.pack(entry)));

test('CAC-8 a value comes back as it was', () => {
  const page = {
    lastModified: 1.5,
    cacheControl: { revalidate: false },
    value: { kind: 'APP_PAGE', html: 'ü\ud83d', headers: { a: ['b'] }, rscData: Buffer.from([0, 255]), segmentData: new Map([['/_tree', Buffer.from('x')], ['', Buffer.alloc(0)]]) },
  };
  assert.deepEqual(roundTrip(page), page);
  // Nothing in the text of an app can look like our own marks.
  const tricky = { value: { kind: 'PAGES', html: '', pageData: { parts: [['html', 1]], maps: ['html'], type: 'Buffer', data: [1] }, body: Buffer.alloc(0), empty: new Map() } };
  assert.deepEqual(roundTrip(tricky), tricky);
  assert.deepEqual(roundTrip({ value: null, lastModified: 1 }), { value: null, lastModified: 1 });
});

test('CAC-8 answers in any order and in any parts, and none after the end', async (t) => {
  const folder = mkdtempSync(join(tmpdir(), 'next-rs-store-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const path = join(folder, 's');
  let peer;
  const questions = [];
  const server = createServer((socket) => {
    peer = socket;
    socket.on('data', (data) => questions.push(data));
  }).listen(path);
  t.after(() => server.close());
  const forgotten = [];
  const store = openStore(path, (key) => forgotten.push(key));
  const answers = [store.get('a', 1), store.get('b', 1)];
  while (Buffer.concat(questions).length < 36) await new Promise((resolve) => setTimeout(resolve, 5));
  const frame = (id, status, value) => {
    const head = Buffer.alloc(17);
    head.writeUInt32BE(9 + value.length);
    head.writeUInt32BE(id, 4);
    head[8] = status;
    head.writeDoubleBE(7, 9);
    return Buffer.concat([head, value]);
  };
  const value = (html) => Buffer.concat(testing.pack({ value: { html } }));
  const all = Buffer.concat([frame(2, 1, value('two')), frame(0, 3, Buffer.from('c')), frame(1, 0, Buffer.alloc(0)), frame(0, 3, Buffer.alloc(0))]);
  for (const byte of all) {
    peer.write(Buffer.from([byte]));
    await new Promise((resolve) => setImmediate(resolve));
  }
  const [first, second] = await Promise.all(answers);
  assert.deepEqual([first.status, first.replaced, first.value], [0, 7, undefined]);
  assert.deepEqual(second.value, { value: { html: 'two' } });
  const late = store.get('d', 1);
  peer.destroy();
  assert.equal((await late).status, NO_REDIS);
  assert.equal(await store.put('e', 1, 1, { value: {} }), false);
  assert.deepEqual(forgotten, ['c', undefined, undefined]);
});

test('CAC-8 a value that is too long to share is packed and reported once', async (t) => {
  const folder = mkdtempSync(join(tmpdir(), 'next-rs-store-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const path = join(folder, 's');
  const kinds = [];
  const server = createServer((socket) => {
    socket.on('data', (data) => {
      kinds.push(data[8]);
      const answer = Buffer.alloc(17);
      answer.writeUInt32BE(9);
      data.copy(answer, 4, 4, 8);
      socket.write(answer);
    });
    t.after(() => socket.destroy());
  }).listen(path);
  t.after(() => server.close());
  const errors = t.mock.method(console, 'error', () => {});
  const store = openStore(path, () => {});
  let reads = 0;
  const large = Buffer.alloc(65 * 1024 * 1024);
  const entry = { get value() { reads++; return { html: '', body: large }; } };
  // Each visit asks to share what Redis does not have.
  for (let visit = 0; visit < 3; visit++) assert.equal(await store.put('page:/large', 1, 60, entry), false);
  assert.deepEqual([kinds, reads, errors.mock.callCount()], [[3], 1, 1]);
  // A later version is another one, and so is the same one when the app wanted it to be new.
  await store.put('page:/large', 2, 60, entry);
  await store.put('page:/large', 2, 60, entry, true);
  assert.deepEqual(kinds, [3, 3, 4]);
});
