import { unstable_cache } from 'next/cache';

/** A value with the tag `posts`. */
export const posts = unstable_cache(async () => Date.now(), ['posts'], { tags: ['posts'] });
