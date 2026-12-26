import { spawn } from 'node:child_process';

// Starts a program that nobody ends. With ?inherit it keeps the output of the app open,
// and does not end at SIGTERM.
export function POST(request) {
  const { pid } = new URL(request.url).searchParams.has('inherit')
    ? spawn('sh', ['-c', "trap '' TERM; exec sleep 120"], { stdio: 'inherit' })
    : spawn('sleep', ['120'], { stdio: 'ignore' });
  return Response.json({ pid });
}
