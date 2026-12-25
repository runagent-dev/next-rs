import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerEnd } from './http.mjs';

test('PERF-4 the load generator finds the end of a response', () => {
  const whole = 'HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc';
  const chunked = 'HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n10\r\n0123456789abcdef\r\n0\r\n\r\n';
  for (const text of [whole, chunked, 'HTTP/1.1 304 Not Modified\r\netag: "a"\r\n\r\n']) {
    assert.equal(answerEnd(Buffer.from(text)), text.length);
    assert.equal(answerEnd(Buffer.from(`${text}HTTP`)), text.length);
  }
  for (const text of [whole, chunked]) {
    for (let cut = 1; cut < text.length; cut++) assert.equal(answerEnd(Buffer.from(text.slice(0, cut))), undefined, `${cut}`);
  }
});
