// A Redis of its own for a test, at a socket in a folder that goes away with it.
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const root = join(import.meta.dirname, '../..');

/** Starts the pinned Redis (scripts/redis.sh). `stop` ends it, and `start` starts it again, empty. */
export async function redis(t) {
  const program = execFileSync(join(root, 'scripts/redis.sh'), ['path'], { encoding: 'utf8' }).trim();
  const folder = mkdtempSync(join(tmpdir(), 'next-rs-redis-'));
  const socket = join(folder, 'redis.sock');
  let child;
  const server = {
    socket,
    /** It keeps its connections and says nothing any more, until `resume`. */
    pause: () => child.kill('SIGSTOP'),
    resume: () => child.kill('SIGCONT'),
    async start() {
      child = spawn(program, ['--port', '0', '--unixsocket', socket, '--save', '', '--appendonly', 'no', '--dir', folder], { stdio: 'ignore' });
      for (const end = Date.now() + 20_000; !existsSync(socket); await new Promise((resolve) => setTimeout(resolve, 20))) {
        if (child.exitCode !== null || Date.now() > end) throw new Error('Redis does not start');
      }
    },
    async stop() {
      if (child.exitCode !== null || child.signalCode !== null) return;
      child.kill('SIGKILL');
      await once(child, 'exit');
      rmSync(socket, { force: true });
    },
  };
  t.after(async () => {
    await server.stop();
    rmSync(folder, { recursive: true, force: true });
  });
  await server.start();
  return server;
}

/** A connection to look into it. */
export async function client(t, { socket }) {
  const { createClient } = createRequire(join(root, 'compat/oracle/package.json'))('redis');
  const own = createClient({ socket: { path: socket } });
  // The Redis of the test can end before it.
  own.on('error', () => {});
  await own.connect();
  t.after(() => own.destroy());
  return own;
}
