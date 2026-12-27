import { fileURLToPath } from 'node:url';

// values.mjs is for `cacheHandlers`: a test changes this file for it.
export default { cacheHandler: fileURLToPath(new URL('./pages.mjs', import.meta.url)), cacheMaxMemorySize: 0 };
