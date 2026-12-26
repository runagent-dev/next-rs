// A stream that begins and goes on until the client leaves.
export function POST() {
  return new Response(new ReadableStream({ start: (stream) => stream.enqueue(new TextEncoder().encode('begun')) }));
}
