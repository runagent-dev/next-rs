# 0006: caching starts on one server, and a shared store comes next

Date: 2026-12-27. Status: in progress for Phase 3. Requirements: CAC-2 to CAC-6, CAC-8, CAC-9, OBS-2.

## The order

1. What the app revalidates survives a restart, when the config asks for it (CAC-3). Done.
2. Timed revalidation: one refresh for each page, however many requests arrive (CAC-2). Done. Rust sends the build's
   version while it is new. What the worker makes later still comes from the worker.
3. The app's own `cacheHandler` and `cacheHandlers`, tested with Redis (CAC-4). Done: they run in the worker, as they
   are, and the build brings their packages.
4. The extra `redis`: a shared cache in Redis from one line in the config, without a `cacheHandler` in the app.
   When Redis is down, the app works without it. Each app and each build has keys of its own.
5. `next-rs purge <app> --tag/--path`, to refresh pages without code in the app.
6. Limits, keys and the explanation of each result (CAC-5, CAC-6, OBS-2).

To run on other platforms, such as Cloudflare Workers, is not a goal. "Other backends" means other stores for the
cache. Decided by the owner of the project on 2026-12-27.

## Pages with a timer

Rust sends the version of the build, without a worker, until its time is over. Then the worker answers, and Next.js
does the rest: the old version for everybody, and one refresh. From then on the worker has the page.

Rust does not read what the worker wrote. `FileSystemCache.set` writes the HTML, the data and the headers of a page
over the old files, at the same time and not in one step, so a reader can get a part of one or two versions.
To send those from Rust too, the worker has to say when a version is whole.

## Where a shared cache of Next.js stops

A `cacheHandler` has all pages, so Rust sends none of them itself: only the handler knows what another server did.

`cacheHandlers` have only the values of `'use cache'`. A static page that shows such a value stays old on every server
except the one that ran `revalidateTag`, under `next start` too (`shared-cache.test.mjs`). The extra `redis` has to
tell all servers.

## Revalidated tags are on disk

`next start` keeps the revalidated tags in the memory of its process (`tags-manifest.external.ts`). When it restarts
after `revalidatePath` or `revalidateTag` and before the next visit, the old version comes back. Seen with the pinned
Next.js on `fixtures/apps/basic`, for a page with a timer and for `unstable_cache`.

The server writes each tag to `cache/revalidated` in the folder of the build, and gives them to the first worker of
the next run. A new build has no such file. The write is not forced to the disk: it survives the end of the server,
also by SIGKILL, but the last ones can be lost with the power of the machine. When the file cannot be written, the
log says it once, and the app works as under `next start`.

This is the extra `keep-revalidations`. Without it, the server forgets the tags as `next start` does.

## What we add is off by default

The default is the behavior of Next.js. Each feature on top of it has a name in `extras`, for all apps or for one, and
`extras = "all"` turns all of them on, also those of later versions. A command that somebody runs by hand, such as
`next-rs purge`, needs no switch. Decided by the owner of the project on 2026-12-27, also for `keep-revalidations`,
which CAC-3 had for everybody.

## Left for later

- the last good page stays up while the app crashes or cannot start. For pages with a timer Next.js has most of it,
  and for the others an old page can be wrong: a deleted post, an old price;
- the most visited pages are made again right after a deploy, before the visitors come.
