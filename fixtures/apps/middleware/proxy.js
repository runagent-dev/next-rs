import { NextResponse } from 'next/server';

export const config = {
  matcher: [
    '/((?!_next/static|skipped).*)',
    { source: '/skipped/has', has: [{ type: 'query', key: 'run', value: 'yes' }] },
    { source: '/skipped/missing', missing: [{ type: 'header', key: 'x-no-proxy' }] },
  ],
};

const waiting = new Set();
const actions = {
  headers() {
    const response = NextResponse.next();
    response.headers.set('x-both', 'proxy');
    response.headers.set('x-from-proxy', 'response');
    return response;
  },
  request(request) {
    const headers = new Headers(request.headers);
    headers.set('x-from-proxy', 'request');
    headers.delete('x-secret');
    return NextResponse.next({ request: { headers } });
  },
  // Without what the client sent, and without what the server says of the client.
  fresh: () => NextResponse.next({ request: { headers: new Headers({ 'x-from-proxy': 'fresh' }) } }),
  // As apps that check a login do.
  guard({ nextUrl, url }) {
    const { pathname } = nextUrl;
    if (['/legacy', '/old', '/dash'].some((path) => pathname.startsWith(path))) return NextResponse.redirect(new URL(`/login?from=${pathname}`, url));
  },
  // Changes the cookies that the page sees.
  bucket(request) {
    request.cookies.set('bucket', 'new');
    return NextResponse.next({ request });
  },
  unbucket(request) {
    request.cookies.delete('bucket');
    return NextResponse.next({ request });
  },
  hostless(request) {
    const headers = new Headers(request.headers);
    headers.delete('host');
    return NextResponse.next({ request: { headers } });
  },
  cookies() {
    const response = NextResponse.next();
    response.cookies.set('session', 'a, b', { path: '/', expires: new Date(2e12) });
    response.cookies.set('second', '2');
    return response;
  },
  see(request) {
    const { pathname, search, href } = request.nextUrl;
    return Response.json({ url: request.url, href, pathname, search, method: request.method, rsc: request.headers.get('rsc') });
  },
  async body(request) {
    return NextResponse.json({ got: (await request.text()).length });
  },
  async read(request) {
    const response = NextResponse.next();
    response.headers.set('x-length', String((await request.text()).length));
    return response;
  },
  stream() {
    let left = 3;
    const body = new ReadableStream({
      async pull(controller) {
        controller.enqueue(new TextEncoder().encode(`part ${left}\n`));
        if (--left === 0) controller.close();
        await new Promise((resolve) => setTimeout(resolve, 10));
      },
    });
    return new Response(body, { status: 418, headers: { 'content-type': 'text/plain', 'x-tea': 'yes' } });
  },
  empty: () => new Response(null, { status: 204 }),
  redirect: (request) => NextResponse.redirect(new URL(request.nextUrl.searchParams.get('to'), request.url)),
  permanent: (request) => NextResponse.redirect(new URL('/dash?a=1', request.url), 308),
  elsewhere: () => NextResponse.redirect('https://example.com/a?b=c'),
  location: () => new Response('made', { status: 201, headers: { location: '/made' } }),
  rewrite(request) {
    return NextResponse.rewrite(new URL(request.nextUrl.searchParams.get('to'), request.url));
  },
  status(request) {
    const to = request.nextUrl.searchParams.get('to');
    return to ? NextResponse.rewrite(new URL(to, request.url), { status: 403 }) : NextResponse.next({ status: 403 });
  },
  throw() {
    throw new Error('the proxy failed');
  },
  // As apps do that change the address, which keeps its slash at the end.
  clone({ nextUrl }) {
    const to = nextUrl.clone();
    to.pathname = to.searchParams.get('to');
    to.searchParams.delete('to');
    return NextResponse.rewrite(to);
  },
  nothing: () => undefined,
  later(request, event) {
    event.waitUntil(new Promise((resolve) => setTimeout(resolve, 100)).then(() => console.log('the proxy is done')));
  },
  async wait(request) {
    // Node and Bun can collect a signal that nothing else holds, and then it never fires. The same with `next start`.
    waiting.add(request);
    console.log('the proxy waits');
    await new Promise((resolve) => request.signal.addEventListener('abort', resolve));
    waiting.delete(request);
    console.log('the client is gone');
  },
};

export function proxy(request, event) {
  // From a header too, because a query changes what the pages see.
  const name = request.headers.get('x-do') ?? request.nextUrl.searchParams.get('do');
  if (name) return actions[name](request, event);
  const response = NextResponse.next();
  response.headers.set('x-proxy-ran', 'yes');
  return response;
}
