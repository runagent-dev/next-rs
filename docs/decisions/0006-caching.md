# 0006: caching starts on one server, and a shared store comes next

Date: 2026-12-27. Status: in progress for Phase 3. Requirements: CAC-2 to CAC-6, OBS-2.

## The order

1. What the app revalidates survives a restart (CAC-3). Done.
2. Timed revalidation from Rust: one refresh for each page, however many requests arrive (CAC-2).
3. The app's own `cacheHandler` and `cacheHandlers`, tested with Redis (CAC-4).
4. Limits, keys and the explanation of each result (CAC-5, CAC-6, OBS-2).

To run on other platforms, such as Cloudflare Workers, is not a goal. "Other backends" means other stores for the
cache. Decided by the owner of the project on 2026-12-27.

## Revalidated tags are on disk

`next start` keeps the revalidated tags in the memory of its process (`tags-manifest.external.ts`). When it restarts
after `revalidatePath` or `revalidateTag` and before the next visit, the old version comes back. Seen with the pinned
Next.js on `fixtures/apps/basic`, for a page with a timer and for `unstable_cache`.

The server writes each tag to `cache/revalidated` in the folder of the build, and gives them to the first worker of
the next run. A new build has no such file. The write is not forced to the disk: it survives the end of the server,
also by SIGKILL, but the last ones can be lost with the power of the machine. When the file cannot be written, the
log says it once, and the app works as under `next start`.

This is a difference from `next start` on purpose. The PRD asks for it.

## What we add is off by default

The default is the behavior of Next.js. Each feature on top of it has its own switch in the config, and one switch
turns all of them on. Decided by the owner of the project on 2026-12-27.

## Proposed, not decided

Each of these is more than the PRD has, and needs the yes of the owner:

- a shared cache in Redis from one line in `next-rs.toml`, without a `cacheHandler` in the app;
- `next-rs purge <app> --tag/--path`, to refresh pages without code in the app;
- the last good page stays up while the app crashes or cannot start;
- the most visited pages are made again right after a deploy, before the visitors come.
