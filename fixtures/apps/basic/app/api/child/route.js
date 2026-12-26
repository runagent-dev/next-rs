import { spawn } from 'node:child_process';

// Starts a program that nobody ends. With ?inherit it keeps the output of the app open.
export function POST(request) {
  const stdio = new URL(request.url).searchParams.has('inherit') ? 'inherit' : 'ignore';
  const { pid } = spawn('sleep', ['120'], { stdio });
  return Response.json({ pid });
}
