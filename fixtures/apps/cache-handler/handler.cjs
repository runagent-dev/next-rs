// Stands for a cache outside the process, such as Redis, that other servers can change too.
const entries = new Map();

module.exports = class Handler {
  async get(key) {
    return entries.get(key) ?? null;
  }
  async set(key, value, { tags = [] } = {}) {
    entries.set(key, { value, lastModified: Date.now(), tags: [...tags, ...(value?.headers?.['x-next-cache-tags']?.split(',') ?? [])] });
  }
  async revalidateTag(tags) {
    for (const [key, entry] of entries) if (entry.tags.some((tag) => [tags].flat().includes(tag))) entries.delete(key);
  }
  resetRequestCache() {}
};
