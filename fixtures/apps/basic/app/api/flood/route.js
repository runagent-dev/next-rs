// Writes 200 MiB to the output, without the end of a line. With ?errors, 4 MiB to the error output after the
// answer: when nobody reads it, that never ends.
export async function POST(request) {
  const part = 'x'.repeat(1024 * 1024);
  if (new URL(request.url).searchParams.has('errors')) {
    setTimeout(() => process.stderr.write(part.repeat(4)), 50);
    return new Response('later');
  }
  for (let i = 0; i < 200; i++) await new Promise((resolve) => process.stdout.write(part, resolve));
  return new Response('written');
}
