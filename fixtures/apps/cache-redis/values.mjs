// A handler for `'use cache'`: the values and the times of the tags are in Redis.
import { deserialize, serialize } from 'node:v8';
import { binary, client } from './client.mjs';

const latest = async (tags) => (tags.length > 0 && client ? Math.max(0, ...(await client.hmGet('tags', tags)).map(Number)) : 0);

export default {
  async get(key) {
    const stored = await binary?.get(`value:${key}`);
    if (!stored) return undefined;
    const { bytes, ...entry } = deserialize(stored);
    if ((await latest(entry.tags)) > entry.timestamp) return undefined;
    return { ...entry, value: new Response(bytes).body };
  },
  async set(key, pending) {
    const { value, ...entry } = await pending;
    const bytes = Buffer.from(await new Response(value).arrayBuffer());
    await client?.set(`value:${key}`, serialize({ ...entry, bytes }));
  },
  async refreshTags() {},
  getExpiration: latest,
  async updateTags(tags) {
    if (tags.length > 0) await client?.hSet('tags', Object.fromEntries(tags.map((tag) => [tag, String(Date.now())])));
  },
};
