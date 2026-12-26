import { spawn } from 'node:child_process';

// Starts a program that nobody ends. With ?inherit it keeps the output of the app open,
// and does not end at SIGTERM. With ?writes it is a group of its own that writes without a pause.
export function POST(request) {
  const { searchParams } = new URL(request.url);
  if (searchParams.has('writes')) {
    const { pid } = spawn('sh', ['-c', 'while :; do echo busy; done'], { stdio: 'inherit', detached: true });
    return Response.json({ pid });
  }
  const { pid } = searchParams.has('inherit')
    ? spawn('sh', ['-c', "trap '' TERM; exec sleep 120"], { stdio: 'inherit' })
    : spawn('sleep', ['120'], { stdio: 'ignore' });
  return Response.json({ pid });
}
