// GET waits until the client goes away; GET ?state says what happened to the last one.
globalThis.hang ??= { state: 'idle' };

export async function GET(request) {
  if (new URL(request.url).searchParams.has('state')) return Response.json(globalThis.hang);
  globalThis.hang.state = 'waiting';
  await new Promise((resolve) => request.signal.addEventListener('abort', resolve));
  globalThis.hang.state = 'aborted';
  return new Response(null);
}
