import { spawn } from 'node:child_process';

// Starts a program that nobody ends.
export function POST() {
  const { pid } = spawn('sleep', ['120'], { stdio: 'ignore' });
  return Response.json({ pid });
}
