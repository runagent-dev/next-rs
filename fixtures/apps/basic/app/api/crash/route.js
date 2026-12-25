export function POST() {
  setTimeout(() => process.exit(7), 10);
  return new Response('bye');
}
