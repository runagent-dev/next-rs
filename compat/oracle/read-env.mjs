// Prints what Next.js reads from <dir>/app.env, as JSON. `$` stays out of the fixture: Next.js also
// replaces variables in the values, and an `env_file` does not.
import { copyFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import env from '@next/env';

const project = mkdtempSync(join(tmpdir(), 'read-env-'));
try {
  copyFileSync(join(process.argv[2], 'app.env'), join(project, '.env'));
  const { loadedEnvFiles } = env.loadEnvConfig(project, false, { info() {}, error: console.error });
  console.log(JSON.stringify(loadedEnvFiles[0].env, null, 2));
} finally {
  rmSync(project, { recursive: true });
}
