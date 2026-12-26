// Images that the app makes, and what else can come back for one.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

export const dynamic = 'force-dynamic';

const photo = () => readFileSync(join(process.cwd(), 'data/photo.png'));
const redirect = (location, status = 307) => new Response(null, { status, headers: { location } });
let count = 0;

const kinds = {
  png: () => new Response(photo(), { headers: { 'content-type': 'image/png' } }),
  // The type that a server claims does not count.
  liar: () => new Response(photo(), { headers: { 'content-type': 'text/html' } }),
  aged: () => new Response(photo(), { headers: { 'cache-control': 'public, max-age=5, s-maxage=1234' } }),
  tagged: () => new Response(photo(), { headers: { etag: '"mine"' } }),
  text: () => new Response('hello', { headers: { 'content-type': 'image/png' } }),
  empty: () => new Response(''),
  missing: () => new Response('no', { status: 404 }),
  broken: () => new Response('no', { status: 503 }),
  throws: () => { throw new Error('no image'); },
  large: () => new Response(new Uint8Array(3_000_001)),
  local: () => redirect('/photo.jpg'),
  relative: () => redirect('photo.jpg'),
  protocol: () => redirect('//evil.test/a.png'),
  self: () => redirect('/_next/image?url=/photo.jpg&w=640&q=75'),
  loop: () => redirect('/img/loop'),
  blank: () => redirect(''),
  remote: (request) => redirect(request.nextUrl.searchParams.get('to')),
  never: () => new Promise(() => {}),
  endless: () => new Response(new ReadableStream({ pull: (stream) => new Promise((resolve) => setTimeout(resolve, 100)).then(() => stream.enqueue(new Uint8Array(1))) })),
  // What reaches the app.
  headers: (request) => (request.headers.get('cookie') || request.headers.get('authorization') ? new Response('private', { status: 418 }) : new Response(photo())),
  // Another image for each address.
  visitor: (request) => new Response(request.headers.get('x-forwarded-for') === '127.0.0.2' ? readFileSync(join(process.cwd(), 'public/small.png')) : photo(), { headers: { 'cache-control': 'private, no-store' } }),
  // Each answer is another image.
  count: () => new Response(new Uint8Array([...photo(), ++count])),
  counted: () => Response.json(count),
};

export const GET = async (request, { params }) => kinds[(await params).kind](request);
