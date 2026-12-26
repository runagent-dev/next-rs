// The load generator: one of several processes that bench/run.mjs starts. Reads its orders from argv
// as JSON { port, paths, users, seconds, rate, host } and prints { latencies, inTime, errors, bytes }.
// `inTime` leaves out the answers that came after the end, which would make a slow server look faster.
// Without `rate` each user sends its next request as soon as the last answer is complete. With it,
// requests start at that rate per second whatever the server does, so that a slow server cannot
// hide its delays.
import { connect } from 'node:net';
import { performance } from 'node:perf_hooks';
import { answerEnd } from './lib/http.mjs';

const { port, paths, users, seconds, rate, host = 'bench.test' } = JSON.parse(process.argv[2]);
const latencies = [];
let errors = 0;
let inTime = 0;
let bytes = 0;
let next = Math.floor(Math.random() * paths.length);
const requests = paths.map((path) => `GET ${path} HTTP/1.1\r\nhost: ${host}\r\naccept: text/html\r\n\r\n`);

/** One connection that stays open. `ask` resolves when the answer is complete. */
function user() {
  let socket;
  let parts = [];
  let done;
  const open = () => {
    socket = connect(port, '127.0.0.1').setNoDelay(true);
    socket.on('data', (chunk) => {
      parts.push(chunk);
      const answer = parts.length === 1 ? chunk : Buffer.concat(parts);
      parts = [answer];
      if (answerEnd(answer) === undefined) return;
      bytes += answer.length;
      parts = [];
      const ok = answer.subarray(9, 10).toString() === '2';
      done?.(ok);
    });
    socket.on('error', () => {});
    socket.on('close', () => {
      done?.(false);
      parts = [];
      open();
    });
  };
  open();
  return (request) => new Promise((resolve) => {
    done = (ok) => {
      done = undefined;
      resolve(ok);
    };
    socket.write(request);
  });
}

const end = performance.now() + seconds * 1000;
async function timed(ask, from) {
  const ok = await ask(requests[next++ % requests.length]);
  const now = performance.now();
  if (ok) latencies.push(now - from);
  else errors++;
  if (ok && now <= end) inTime++;
}

if (rate) {
  const free = Array.from({ length: users }, user);
  const waiting = [];
  const start = performance.now();
  for (let i = 0; ; i++) {
    const at = start + (i * 1000) / rate;
    if (at > end) break;
    const wait = at - performance.now();
    if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
    const ask = free.pop() ?? user();
    // From when the request was due, which counts the time that it had to wait.
    waiting.push(timed(ask, Math.max(at, wait > 0 ? performance.now() : at)).then(() => free.push(ask)));
  }
  await Promise.all(waiting);
} else {
  await Promise.all(Array.from({ length: users }, async () => {
    const ask = user();
    while (performance.now() < end) await timed(ask, performance.now());
  }));
}
process.stdout.write(JSON.stringify({ latencies: latencies.map((ms) => Math.round(ms * 1000) / 1000), inTime, errors, bytes }), () => process.exit(0));
