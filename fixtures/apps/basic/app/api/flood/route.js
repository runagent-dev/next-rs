// Writes 200 MiB to the output, without the end of a line.
export async function POST() {
  const part = 'x'.repeat(1024 * 1024);
  for (let i = 0; i < 200; i++) await new Promise((resolve) => process.stdout.write(part, resolve));
  return new Response('written');
}
