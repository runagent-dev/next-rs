// ?text= is its last output, without the end of a line.
export function POST(request) {
  const text = new URL(request.url).searchParams.get('text');
  if (text) process.stdout.write(text);
  setTimeout(() => process.exit(7), 10);
  return new Response('bye');
}
