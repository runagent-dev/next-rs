import { unstable_cache } from 'next/cache';

/** The time of the first call. The build makes that call. */
export const stamp = unstable_cache(async () => Date.now(), ['stamp']);
