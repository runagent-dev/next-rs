// Holds ?mib= of JavaScript heap while it answers.
export function GET(request) {
  const mib = Number(new URL(request.url).searchParams.get('mib'));
  const held = [];
  // Small numbers stay on the heap; buffers and long strings would not.
  for (let i = 0; i < mib; i++) held.push(Array.from({ length: 131072 }, (_, n) => n));
  return Response.json({ held: held.length });
}
