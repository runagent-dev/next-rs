// The way to the cache that the app shares with other servers (CAC-8). The server has the connection to Redis, and
// this process never sees its address. `Asker` in crates/next-rs-host/src/shared.rs is the other side.
import { connect } from 'node:net';

/** How an answer begins. */
const YES = 1;
export const NO_REDIS = 2;
const FORGET = 3;
/** Redis has only something older, or nothing. */
export const BEHIND = 4;

/** `MAX_FRAME` on the other side, which ends the connection after a longer message. */
const MAX_FRAME = 64 * 1024 * 1024;

const number = (value) => {
  const bytes = Buffer.alloc(4);
  bytes.writeUInt32BE(value);
  return bytes;
};
const time = (value) => {
  const bytes = Buffer.alloc(8);
  bytes.writeDoubleBE(value);
  return bytes;
};

/** `onForget` hears of each key that another server changed, and gets nothing when that can be any of them. */
export function openStore(path, onForget) {
  const socket = connect(path);
  const waiting = new Map();
  let last = 0;
  let isOpen = true;
  const ask = (body) =>
    new Promise((resolve) => {
      const size = body.reduce((sum, part) => sum + part.length, 0);
      if (!isOpen || size > MAX_FRAME) return resolve({ status: NO_REDIS, replaced: 0 });
      last = (last % 0xffffffff) + 1;
      waiting.set(last, resolve);
      socket.write(Buffer.concat([number(size), number(last), ...body]));
    });

  // A value can be large, so its parts come together only once.
  let parts = [];
  let size = 0;
  let needed = 8;
  socket.on('data', (part) => {
    parts.push(part);
    size += part.length;
    while (size >= needed) {
      const all = parts.length === 1 ? parts[0] : Buffer.concat(parts);
      parts = [all];
      const end = 8 + all.readUInt32BE(0);
      needed = end;
      if (size < end) return;
      const status = all[8];
      const value = all.subarray(17, end);
      if (status === FORGET) onForget(value.length > 0 ? value.toString() : undefined);
      else {
        const id = all.readUInt32BE(4);
        waiting.get(id)?.({ status, replaced: all.readDoubleBE(9), value });
        waiting.delete(id);
      }
      parts = [all.subarray(end)];
      size -= end;
      needed = 8;
    }
  });
  socket.on('error', (error) => console.error(`next-rs worker: the shared cache: ${error.message}`));
  socket.on('close', () => {
    isOpen = false;
    onForget();
    for (const resolve of waiting.values()) resolve({ status: NO_REDIS, replaced: 0 });
    waiting.clear();
  });

  /** The time of what was too long to share. Redis never has it, so each visit would pack it again. */
  const tooLong = new Map();

  return {
    /**
     * The value of a key if it is not older than `than`: `{ status, replaced, value }`. `replaced` is the time when a page
     * of the build, or what the app wanted to be new, got its last other version, wherever that is now.
     */
    async get(key, than) {
      const { status, replaced, value } = await ask([Buffer.from([0]), time(than), Buffer.from(key)]);
      return { status, replaced, value: status === YES ? unpack(value) : undefined };
    },
    /**
     * Shares a value for `age` seconds. Gives whether it is the newest now. With `isAsked` the app wanted a new one, so
     * the others must not use what they have, also when Redis is away now.
     */
    async put(key, at, age, value, isAsked) {
      if (!isAsked && tooLong.get(key) === at) return false;
      const name = Buffer.from(key);
      const head = (kind) => [Buffer.from([isAsked ? kind + 1 : kind]), time(at), number(Math.min(Math.max(Math.ceil(age) || 0, 1), 0xffffffff)), number(name.length), name];
      let body = [...head(1), ...pack(value)];
      const size = body.reduce((sum, part) => sum + part.length, 0);
      if (size > MAX_FRAME) {
        console.error(`next-rs worker: a cache entry of ${size} bytes is too long to share`);
        // The others still have to know that theirs is old.
        body = head(3);
        if (tooLong.size >= 1000) tooLong.clear();
        tooLong.set(key, at);
      }
      const { status } = await ask(body);
      return status === YES;
    },
  };
}

/** JSON with the bytes behind it: those of a `Buffer`, and of each `Buffer` in a `Map`. For one level of `value`. */
function pack({ value, ...rest }) {
  const parts = [];
  const plain = {};
  const add = (name, bytes, key) => parts.push([name, bytes, key]);
  for (const [name, own] of Object.entries(value ?? {})) {
    if (own instanceof Uint8Array) add(name, own);
    else if (own instanceof Map) {
      // Also when it is empty.
      add(name, Buffer.alloc(0));
      for (const [key, bytes] of own) add(name, bytes, key);
    } else plain[name] = own;
  }
  const maps = Object.entries(value ?? {}).filter(([, own]) => own instanceof Map).map(([name]) => name);
  const head = Buffer.from(JSON.stringify({ ...rest, value: value && plain, maps, parts: parts.map(([name, bytes, key]) => [name, bytes.length, key]) }));
  return [number(head.length), head, ...parts.map(([, bytes]) => bytes)];
}

function unpack(bytes) {
  const start = 4 + bytes.readUInt32BE(0);
  const { maps, parts, ...entry } = JSON.parse(bytes.subarray(4, start).toString());
  for (const name of maps) entry.value[name] = new Map();
  let at = start;
  for (const [name, length, key] of parts) {
    // A copy: the rest of the message can go away.
    const own = Buffer.from(bytes.subarray(at, (at += length)));
    if (!maps.includes(name)) entry.value[name] = own;
    else if (key != null) entry.value[name].set(key, own);
  }
  return entry;
}

export const testing = { pack, unpack };
