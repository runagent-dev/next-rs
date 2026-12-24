import { join } from 'node:path';

// Above the folder of the lockfile, as an app with shared packages has it.
const outputFileTracingRoot = join(import.meta.dirname, '../../..');

export default { outputFileTracingRoot, turbopack: { root: outputFileTracingRoot } };
