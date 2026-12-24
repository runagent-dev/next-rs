// Contract tests of every deploy target in compat/targets/ against a tiny app
// (docs/01-app/03-api-reference/07-adapters/04-testing-adapters.mdx at v16.5.3). Slow (pnpm
// install and next build), so they run only with NEXT_RS_SLOW_TESTS=1:
//   NEXT_RS_SLOW_TESTS=1 node --test compat/targets/targets.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { cpSync, existsSync, mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';

const run = promisify(execFile);
const here = new URL('.', import.meta.url).pathname;
const targets = readdirSync(here).filter((d) => existsSync(join(here, d, 'deploy.sh')));
const skip = process.env.NEXT_RS_SLOW_TESTS === '1' ? false : 'slow; set NEXT_RS_SLOW_TESTS=1';

for (const target of targets) {
  test(`target ${target} follows the deploy, logs and cleanup contract`, { skip, timeout: 600_000 }, async () => {
    const app = mkdtempSync(join(tmpdir(), `next-rs-target-${target}-`));
    cpSync(join(here, 'smoke-app'), app, { recursive: true });
    const script = (name) => join(here, target, `${name}.sh`);
    try {
      // The harness (execa) waits for stdout to close: a server that keeps it open hangs here.
      const deployed = await run(script('deploy'), [], { cwd: app, timeout: 540_000 });
      const url = deployed.stdout.trim();
      assert.match(url, /^https?:\/\/[^\s]+$/, 'stdout is exactly one URL');
      assert.match(await (await fetch(url)).text(), /hello smoke/);

      const env = { ...process.env, NEXT_TEST_DIR: app, NEXT_TEST_DEPLOY_URL: url };
      const logs = (await run(script('logs'), [], { cwd: app, env })).stdout;
      for (const marker of ['BUILD_ID', 'DEPLOYMENT_ID', 'NEXT_SUPPORTS_IMMUTABLE_ASSETS']) {
        // The harness takes the first match and rejects a blank value.
        assert.match(logs, new RegExp(`${marker}: \\S`), marker);
      }

      await run(script('cleanup'), [], { cwd: app, env });
      await assert.rejects(fetch(url), 'the server is stopped after cleanup');
    } finally {
      await run(script('cleanup'), [], { cwd: app }).catch(() => {});
      rmSync(app, { recursive: true, force: true });
    }
  });
}
