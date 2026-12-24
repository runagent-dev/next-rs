async function echo(request) {
  const seen = Object.fromEntries(request.headers);
  return Response.json(
    { method: request.method, url: request.url, headers: seen, body: await request.text() },
    { status: 201, headers: { 'x-echo': '1' } },
  );
}

export { echo as GET, echo as POST, echo as PUT };
