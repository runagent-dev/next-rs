import { NextResponse } from 'next/server';

export const config = { matcher: ['/mw/:path*', '/campaign'] };

export function proxy(request) {
  const { pathname, search } = request.nextUrl;
  if (pathname === '/campaign') {
    const to = new URL('/up/offer', request.url);
    for (const [name, value] of [...request.nextUrl.searchParams, ['src', 'a/b'], ['medium', 'one two']]) to.searchParams.append(name, value);
    return NextResponse.rewrite(to);
  }
  const headers = new Headers(request.headers);
  headers.set('x-from-proxy', 'request');
  if (headers.has('x-hostless')) headers.delete('host');
  const response = NextResponse.rewrite(new URL(pathname.slice(3) + search, process.env.UPSTREAM), { request: { headers } });
  response.headers.set('x-from-proxy', 'response');
  response.headers.set('x-up', 'proxy');
  response.cookies.set('session', '1');
  return response;
}
