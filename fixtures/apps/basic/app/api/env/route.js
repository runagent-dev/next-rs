export function GET() {
  const { FROM_FILE, SECRET, NEXT_RS_PRIVATE, NODE_ENV } = process.env;
  return Response.json({ file: FROM_FILE ?? null, secret: SECRET ?? null, ours: NEXT_RS_PRIVATE ?? null, node: NODE_ENV, cwd: process.cwd().split('/').at(-1) });
}

export const dynamic = 'force-dynamic';
