# 0006: caching starts on one server, and a shared store comes next

Date: 2026-12-27. Status: accepted for Phase 3. Requirements: CAC-2 to CAC-6, CAC-8, CAC-9, OBS-2.

## The order

1. What the app revalidates survives a restart, when the config asks for it (CAC-3). Done.
2. Timed revalidation: one refresh for each page, however many requests arrive (CAC-2). Done. Rust sends the build's
   version while it is new. What the worker makes later still comes from the worker.
3. The app's own `cacheHandler` and `cacheHandlers`, tested with Redis (CAC-4). Done: they run in the worker, as they
   are, and the build brings their packages.
4. The extra `redis`: a shared cache in Redis from one line in the config, without a `cacheHandler` in the app
   (CAC-8). Done, see below.
5. `next-rs purge <app> --tag/--path`, to refresh pages without code in the app (CAC-9). Done, for the apps of
   `next-rs serve`: `start` has no admin socket to ask. A page of the App Router is made again on its next visit, one
   of the Pages Router at once, as with `revalidatePath` and `res.revalidate()`. The command ends when the worker
   knows, so the next visit is new for sure. An app with a `cacheHandler` or `cacheHandlers` of its own starts for it,
   and its handlers hear of the tag as from `revalidateTag`.
6. Limits for disk and memory (CAC-6). Done, see below.
7. Nobody gets the answer of another user (CAC-5). Tested with many users at once, two servers and one Redis. Rust
   keeps no answer for later yet, and Next.js has only the path in its keys. When BSY-2 and BSY-3 add such answers,
   their keys come from `allowQuery` and `allowHeader` of the build.
8. `next-rs cache explain <url>` says what the next visit of an address gets, hit, stale or miss, with the age, the tags
   and the reason (OBS-2). Done, for the apps of `next-rs serve`. The question goes the way of a visit, and the worker
   stops at the place where every handler of Next.js asks for the cache (`handleResponse`). So the key and the answer
   are those of a visit, also with a `cacheHandler` of the app, but no page runs. The middleware does. It does not look
   into the data within a page (`fetch`, `unstable_cache`, `'use cache'`).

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
except the one that ran `revalidateTag`, under `next start` too (`shared-cache.test.mjs`). The extra `redis` tells
all servers.

## The extra `redis`

`redis = "redis://…"` in `next-rs.toml`, for all apps or for one, or `NEXT_RS_REDIS` in the environment of the server.
The address is the switch: `extras = "all"` has none, so it does not turn this on. An app with a `cacheHandler` of its
own keeps that one.

- **The server has the connection, not the app.** The app never sees the address or its password (SEC-1), and an app
  that sleeps still hears what other servers revalidate. Each worker asks over a socket that is only for its own app.
- **The caches of Next.js stay in front.** The worker puts ours at `@next/cache-handlers`, the place that Next.js has
  for a host. They use `FileSystemCache` and the default handler of `'use cache'`, and ask Redis only for what they do
  not have or what another server changed. Every change goes to all servers, so a hit in memory costs nothing more.
- **The newest version wins,** on every server, also when two of them make a page at the same time.
- **A 404 of the build has the time of the build.** Next.js gives it the time of its first visit, and then it would
  replace the page that somebody published meanwhile (`notFoundRoutes` in `IncrementalCache.get`).
- **Tags and replaced pages stay in Redis,** for servers that start later. If Redis loses them, because it is full or
  empty after a restart, the servers that run put them back. If it comes back with an old copy, a page from before the
  last change is not used, and a server with a newer version of any page shares that one again.
- **Redis can go away.** One request waits up to a second for a Redis that hangs; the others do not wait until it is
  back. Each server then works alone. What the app revalidates meanwhile reaches the others when Redis is back.
  It then gets a new time. A server that did not know of it can have made a page meanwhile from the old data, and that
  page would count as newer. So some pages are made once more after a break. This is so for tags, and for the pages of
  `res.revalidate()` with their data. What the app wanted and a version that the timer made are two different news, so
  that the second one never hides the first.
- **Each app and each build has keys of its own,** from its name and a hash of the manifest of the build. So all servers
  have to run the same build: build once and copy it. A key ends 30 days after its version was made. A server that still
  has that version shares it again on the next visit.

What the operator has to do:

- **One Redis for each environment.** Staging and production with the same build and one Redis would show each other's
  pages. Another database number is not enough: the messages of Redis go to all of them.
- **A memory policy that throws old keys away,** such as `maxmemory-policy allkeys-lru`. With the default of Redis,
  `noeviction`, a full one takes nothing new, and the servers no longer share.

When a server cannot make a new version of a page, it keeps the old one for some seconds, as Next.js does, and only for
itself. The others do not get it.

Next.js writes the files of a page over the old ones, one by one, and a visit in that moment can read an empty page. Under
`next start` that is over at once, but here all servers would get it and keep it. So with `redis` a visit that needs the
files waits until they are written, and the writer waits for those who read them.

When a server cannot write a page, because its folder is read-only or the disk is full, the others still get it. The
`.meta` file of a page is empty until its other files are there, so nobody takes a part of a page for the page, also not
after the end of a worker that was writing. This is within one server: each needs a folder of its own.

The memory of Next.js does not take a version that is larger than all of it, and keeps the small one from before. With
`redis` that one goes, or the server would show it for ever, and share the new version with the time of the old one.

Limits: an entry of more than 64 MiB is not shared. When the app wanted it to be new, or the build has the page, the others
hear that theirs is old; otherwise the timer of each server decides, as without Redis. Two servers that show such a page
of the build make it again on each visit in turn after a revalidation. The names of all revalidated tags stay for as long
as a server of the build runs, and so do those of what `res.revalidate()` made again. Another server shows a change some milliseconds later, not at once. The clocks of the servers have to agree
(NTP), as with every shared cache of Next.js: its entries and its tags have the times of the machines that made them.
It needs Redis 6 or Valkey, at one address: no Redis Cluster. The cache of `fetch` in middleware on the Edge runtime
is not shared.

A page that was not found during the build, was published, and is not found again with a timer of 3 to 30 seconds is made
on each visit when Redis lost it: such a 404 looks like one that Next.js keeps because the app failed. The answer is right.

A server that starts waits up to five seconds for a Redis that takes the connection and does not answer, or has very
many news. It has two connections for each app: Redis ends one that listens when more than 32 MB wait for it.

With a `proxy.js`, `unstable_cache` in an API route keeps its value, as without one. `next start` makes it again for each
request then, because the proxy leaves a cache without a handler (`server/web/adapter.ts`).

A clock that jumps while the server runs, as in a virtual machine that was paused, has the same effect as clocks that do
not agree: Next.js in the worker keeps the time of its start.

An old version can be back, or stay, in these cases:

- a server makes a page from the old data in the moment, below one second, before it hears of the revalidation;
- a server misses a revalidation while Redis is away, makes a page, and restarts before Redis is back;
- the news of replaced pages, while no server of the app runs. The servers that start next show the version of the build
  until somebody revalidates the page again;
- a newer version of a page of the Pages Router that the build does not have, right before a server restarts. That one
  can show the older version from its disk once, until a server with the newer one gets a visit.

The build notes when it was made. Without that, a copy of the build with new file times would count as newer than what
other servers revalidated before the copy.

## Revalidated tags are on disk

`next start` keeps the revalidated tags in the memory of its process (`tags-manifest.external.ts`). When it restarts
after `revalidatePath` or `revalidateTag` and before the next visit, the old version comes back. Seen with the pinned
Next.js on `fixtures/apps/basic`, for a page with a timer and for `unstable_cache`.

The server writes each tag to `cache/revalidated` in the folder of the build, and gives them to the first worker of
the next run. A new build has no such file. The write is not forced to the disk: it survives the end of the server,
also by SIGKILL, but the last ones can be lost with the power of the machine. When the file cannot be written, the
log says it once, and the app works as under `next start`.

This is the extra `keep-revalidations`. Without it, the server forgets the tags as `next start` does.

Each line has the time of the change too, so with `redis` the newer one of the two wins, the file or Redis.

Known bug, older than this change and the next one to fix: a page that was there and is "not found" after
`res.revalidate()` or a purge can come back. `FileSystemCache.set` keeps a 404 only in memory, so when the app slept, or its
worker ended, the next worker finds the old page on disk. `next start` forgets it only at a restart, because it never
sleeps. The same goes for every new version with `isrFlushToDisk: false`. With `redis` both are right.

A page that is being made while somebody revalidates it counts as new when it is ready, also with data from before.
`FileSystemCache.set` gives it the time when it ends. That is so under `next start`, and `next-rs purge` does not
change it: to be sure, purge again after the page is made.

## Limits

Next.js has a limit for its cache in memory (`cacheMaxMemorySize`) and none for the pages and values on disk, so an app
with many paths can fill it. `[cache]` in `next-rs.toml`, or `--cache-disk-limit` and `--cache-memory-limit` of `start`:

- `disk_limit` is for all apps together. The oldest entries go first, as a whole, and are made again on the next visit.
  What the build made is not counted and stays, and so does a folder that a link leads to outside of the build. The same
  is true for the new version of a page that was not found during the build: without it, the page would be the 404 of the
  build again. There is one version for each such page of the build, so they do not grow without end. The server looks
  every five seconds while a worker runs, and less often when a look takes long: at most a fiftieth of the time goes to it, so
  after one of four seconds the next comes after more than three minutes. The cache can be over the limit for that time. Each file counts as whole blocks of 4 KiB, as it takes them on the disk. Empty
  folders of pages that are gone go after a minute;
- `memory_limit` is for each worker and lowers `cacheMaxMemorySize`, never raises it. As there, the pages and the values
  of `'use cache'` have it separately.

Images have the limit of next.config (`maximumDiskCacheSize`), as in Next.js.

## What we add is off by default

The default is the behavior of Next.js. Each feature on top of it has a name in `extras`, for all apps or for one, and
`extras = "all"` turns all of them on, also those of later versions. One that needs a value, such as `redis`, has a
setting of its own instead. A command that somebody runs by hand, such as
`next-rs purge`, needs no switch. Decided by the owner of the project on 2026-12-27, also for `keep-revalidations`,
which CAC-3 had for everybody.

## Left for later

- the last good page stays up while the app crashes or cannot start. For pages with a timer Next.js has most of it,
  and for the others an old page can be wrong: a deleted post, an old price;
- the most visited pages are made again right after a deploy, before the visitors come.
