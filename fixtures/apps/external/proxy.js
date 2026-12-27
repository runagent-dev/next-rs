import { NextResponse } from 'next/server';

export const config = { matcher: ['/mw/:path*', '/campaign', '/up/moved', '/fixed/cookie'] };

export function proxy(request) {
  const { pathname, search } = request.nextUrl;
  if (/^\/(up|fixed)/.test(pathname)) {
    const response = NextResponse.next();
    if (request.headers.has('x-session')) response.cookies.set('session', 'new');
    return response;
  }
  if (pathname === '/campaign') {
    const to = new URL(request.headers.has('x-far') ? '/far/offer' : '/up/offer', request.url);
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
