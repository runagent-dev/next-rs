// A `cacheHandler` as apps write it for more than one server: all entries are in Redis, with a set of keys for each tag.
import { deserialize, serialize } from 'node:v8';
import { binary, client } from './client.mjs';

export default class Handler {
  async get(key) {
    const entry = await binary?.get(`entry:${key}`);
    return entry ? deserialize(entry) : null;
  }

  async set(key, value, { tags = [], cacheControl } = {}) {
    if (!client) return;
    const all = [...tags, ...(value?.headers?.['x-next-cache-tags']?.split(',') ?? [])];
    await client.set(`entry:${key}`, serialize({ value, lastModified: Date.now(), cacheControl }));
    for (const tag of all) await client.sAdd(`tag:${tag}`, key);
  }

  async revalidateTag(tags) {
    for (const tag of [tags].flat()) {
      const keys = (await client?.sMembers(`tag:${tag}`)) ?? [];
      if (keys.length > 0) await client.del(keys.map((key) => `entry:${key}`));
    }
  }

  resetRequestCache() {}
}
