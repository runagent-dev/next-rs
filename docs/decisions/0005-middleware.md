# 0005: middleware runs in the worker, and Rust applies its answer

Date: 2026-12-26. Status: accepted for Phase 4. Requirements: RTE-6, SEC-2, BLD-3.

## The order of the phases

Middleware and the other routing features (RTE-6) come before Phase 3, because 17 of the 24 real apps in
`compat/real-apps.json` have middleware and could not start without it. The public demo and the five users of Phase 2
wait: the project first gets all features of version 1.0. Decided by the owner of the project on 2026-12-26.

## Who does what

- **The router** (`Router::start`) stops where the turn of middleware is, and goes on (`Router::resume`) with the
  address and the headers that it left. `Router::resolve` panics rather than skip it.
- **The worker** runs it: `proxy.ts` as a module of Node, `middleware.ts` in the Edge sandbox of Next.js, whose files
  the build adds to the output. It returns the answer as it is, with the status and the headers in `x-next-rs`.
- **The server** does with this answer what `resolve-routes.ts` does: headers for the page and for the client, a
  rewrite, a redirect or an answer of its own. Then files and prerendered pages still come from Rust.

So a request that middleware matches needs the worker twice when the page does too, and once when Rust has the page.
An app sleeps less when its `matcher` covers files and prerendered pages.

A rewrite to another server, of next.config or of middleware, goes from Rust to that server
(`crates/next-rs-host/src/external.rs`), as `proxyRequest` does. It does not wake an app that sleeps, unless
middleware matches the request: middleware runs first, in the worker.
Each request gets a new connection. To reuse one would be faster, but the other server may close it just then, and the
request fails.

## What happens when it cannot run

The request fails with an error. It never goes on without middleware, which may be what checks a login. An older server
refuses such a build when it starts. The manifest has version 3 since languages and hidden pages, because an older
server would show pages that `useFileSystemPublicRoutes: false` hides.

## The body of a request

Middleware and the page both read it, so the server keeps it in memory, up to `experimental.proxyClientMaxBodySize`
(10 MB by default), as `next start` does. Of a longer body only the start reaches the app, and the log says so.

## Languages

The router follows `i18n` of next.config (`crates/next-rs-router/src/locale.rs`): it finds the language in the address,
the domain, the cookie or `accept-language`, and tells it to the page. A page of the Pages Router has an address in
each language, and the App Router has none: only the languages in its own folders.

## Pages without an address of their own

With `useFileSystemPublicRoutes: false` only a rewrite of next.config leads to a page. A rewrite of middleware does not,
as in `next start`. Files keep their address.

## Not done

- A `POST` for an unknown path of a page with `getStaticProps` and `fallback: false` gets the page for 404, or what a `fallback`
  rewrite or a wider route gives. `next start` refuses it with 405 first.
- Middleware in Go: `next-rs build` refuses it by name.
- The bodies that wait for middleware have a limit each, but not together, as in `next start`. A limit for all of them
  comes with the other limits of Phase 5.
- A WebSocket that a rewrite sends to another server does not open: we answer the request as an ordinary one.

## Reviewed differences from `next start`

- For an unknown path of a `fallback: false` page, `next start` with languages begins again without the language in the
  address. So `/fr/only/a` gets the rules and middleware of the default language, and with a base path its data even
  redirects to an address outside of the app. We keep the language: the `fallback` rewrites apply, then the answer is 404.
- Where a page with `dynamicParams = false` does not have a path, and a wider route of the app folder does, `next start`
  answers the client router with 500. We send it the data of the wider route.
- Of a body longer than `proxyClientMaxBodySize`, `next start` sends only the start to another server, also when no
  middleware reads it. We send all of it, as it streams through and takes no memory. After middleware the limit applies.
- With `skipTrailingSlashRedirect`, `/_next/data/<build>/a.json/` leads to the data of `/a`. Middleware sees `/a`
  then (with `skipProxyUrlNormalize` the address as it is). In `next start` it does not with a base path, or with languages and none in the address, so a check of the path
  misses the page.
- The same for data behind the path of `assetPrefix`, such as `/cdn/_next/data/<build>/a.json`: middleware sees `/a`, and
  in `next start` only the address in `/cdn`. We answer with the data, and `next start` can answer with the page. Small and capital letters are the same there, as in the rule of the build.
- A cookie of middleware reaches the client also when a rule of next.config sends the request to another server that
  sets none. `next start` drops it then.
- The certificate of another server must come from an authority. A server that uses the certificate of the authority
  itself, as `openssl req -x509` makes it, does not work, also not with `NODE_EXTRA_CA_CERTS`.
- With `i18n`, `/en/_next/data/<build>/a.json`, which no client router asks for, can give the page `/a` in `next start`.
  We answer 404.
- A `content-type` that middleware sets does not change the type of a prerendered page. In `next start` it does.
- A rewrite to `/a?q=:path*` whose `:path*` is absent gives the page `q=` here, and the text `:path*` in `next start`.
  A rewrite to `/x/:a?` whose `:a?` is absent goes to `/x`, and `next start` answers 500. A redirect to `/:path*` without
  it goes to `/`, and `next start` sends an empty address, which a browser takes as the same page again.
  And the client router hears of `q=a/b` here for two segments, as the page does, where `next start` tells it `q=ab`.
  In what it hears of the path, a `?` of a value is `%3F` here, and `?` in `next start`.
- The same for text before the list: `/mix/:path*` to `/a?q=x-:path*` gives the page `x-a/b` here and `x-ab` in `next start`.
- A redirect or a header with `:path` for a `:path*` of the source works here.
  `next start` answers 500 as soon as the request has a part there, so no working app has it.
- When a rule sets cookies as `Set-Cookie` and others as `set-cookie`, we send all. `next start` sends only the last group.
- A rewrite to `/a?q=:id#part` does not add `id` to the query here. `next start` does.
- With `experimental.runtimeServerDeploymentId`, the data that the build made has no `x-nextjs-deployment-id`.
- The value of a header in next.config that has `$1` as text gets the first parameter of the source there. The build does
  not say which `$1` the app wrote.
- Another server gets the parameters in the order of the client. `next start` puts names that are numbers first:
  `?2=x&b=1` for `?b=1&2=x`.
- With `i18n` and `assetPrefix: '/cdn'`, the page for the 404 of `/cdn/fr/a` is in French, and in `next start` in the
  default language.
- A rewrite to `/file.:path*` leads to `/file.a/b` for two segments, and in `next start` to `/file.a.b`. The build does not
  say which parameter is a list.
- The value of a header such as `https://x.test/:path*` has no `:path*` here when it is absent. `next start` sends that text.
- With `middleware.ts` and `i18n`, `next start` answers the home page with an empty 200. We send the page,
  as both do with `proxy.ts`.
- With `i18n` and a base path, middleware that rewrites the data of a page in another language than the default one
  (`nextUrl.clone()` with a new `pathname`) leads to that data. `next start` answers 404.
- With a base path, `/_next/data/<build>/a.json` outside of it is 404 in both. The body is `{}` in `next start`, and here
  the page for 404.
- With `i18n`, an address such as `/en/a` can be a page of both folders. `next start` chooses by how the client wrote
  it. `next-rs build` refuses such an app by name.
- For `/_next/data/<build>/foo.json`, which no client router asks for then, `app/[...slug]` gets the parameters of `/foo`.
  In `next start` it gets those of the whole address.
- A client cannot send any `x-middleware-*` header except `x-middleware-prefetch`. `next start` removes only those
  that it uses.
- With `-H 127.0.0.1`, `next start` does not know itself by the name `localhost` that middleware sees. It sends itself
  a request for each rewrite, and middleware runs again. We rewrite in place.
- When middleware rewrites to a path that nobody can decode, and an intercepting route could match it, `next start`
  answers 500. We answer 400, as both do for other routes.
- Only a trusted proxy (`--trusted-proxy`, SEC-3) can send `forwarded` and headers that begin with `x-forwarded-`. We
  remove those of all others before middleware and the app see them.
  `next start` believes everybody.
- The app does not see `x-invoke-path`, `x-invoke-query` and `x-invoke-output` of a client. Older versions of Next.js
  took orders from them.
- Of a body that is too long, `next start` drops the whole chunk that goes over the limit. We keep what fits.
