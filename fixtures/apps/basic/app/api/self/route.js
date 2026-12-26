// Sends a first part, and a moment later what the app says to itself at its own address.
export function GET() {
  const { PORT } = process.env;
  const encoder = new TextEncoder();
  const body = new ReadableStream({
    async start(controller) {
      controller.enqueue(encoder.encode('first '));
      await new Promise((resolve) => setTimeout(resolve, 700));
      const said = await fetch(`http://localhost:${PORT}/hi.txt`).then((r) => `status ${r.status}`, (e) => `error ${e.cause?.code ?? e.code}`);
      controller.enqueue(encoder.encode(said));
      controller.close();
    },
  });
  return new Response(body, { headers: { 'content-type': 'text/plain' } });
}

export const dynamic = 'force-dynamic';
