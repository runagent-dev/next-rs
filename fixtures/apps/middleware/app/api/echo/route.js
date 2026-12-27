async function echo(request) {
  const seen = Object.fromEntries([...request.headers].filter(([name]) => /^x-(?!forwarded)|^content-/.test(name)).sort());
  const forwarded = [...request.headers].filter(([name]) => name.startsWith('x-forwarded')).map(([name, value]) => (name === 'x-forwarded-host' ? `${name}: ${value}` : name)).sort();
  const url = new URL(request.url);
  const body = await request.text();
  return Response.json({ method: request.method, path: url.pathname + url.search, seen, forwarded, length: body.length, body: body.slice(0, 100) }, { headers: { 'x-from': 'handler' } });
}
export { echo as DELETE, echo as GET, echo as POST, echo as PUT };
