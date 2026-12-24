import { fileURLToPath } from 'node:url';

export default { cacheHandler: fileURLToPath(new URL('./handler.cjs', import.meta.url)), cacheMaxMemorySize: 0 };
