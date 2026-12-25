export function GET() {
  return new Response(null, { status: 204, headers: { 'content-type': 'text/plain' } });
}
