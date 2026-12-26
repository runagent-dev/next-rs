# 0004: how many apps share one server

Date: 2026-12-26. Status: accepted for Phase 2. Requirements: APP-1 to APP-4, APP-6, OBS-1, SEC-1, SEC-5.

## Each app also has a private address

`next-rs serve` listens at one public address and finds the app by the `host` header. An unknown name gets 404.

Next.js also sends requests to the app itself: `res.revalidate()` and the redirect of a Server Action go to
`__NEXT_PRIVATE_ORIGIN`. Apps do the same with `http://localhost:${PORT}`. At the public address such a request
does not name an app. So each app gets a second listener, at `127.0.0.1` (and `::1`) and a free port, where only it answers.
`PORT` and `request.url` in the app have that port. For the app this is as `next start` behind a proxy.

- An app that calls `http://localhost:3000` with a fixed port gets 404. It has to use `PORT` or its public URL.
- The port changes with each start of the server.
- Any program on the machine can reach that port, as it can reach the port of `next start`.

## What a worker gets of our environment

Only `PATH`, `HOME`, `LANG`, `LC_ALL`, `TZ` and `TMPDIR`, then its `env_file`. `start` still passes everything on,
because there the environment is that of the app. An `env_file` reads as a `.env` file of Next.js, but a `$` stays
a `$`, and a line that is no variable is an error, as is a value that begins with a quote and has no end of it or
more text after it. These variables win over the `.env` files of the app, exactly as
they are. All workers run as the user of the server, so an app that wants to can read the variables of another one in
`/proc`: the apps of one server have to trust each other until SEC-6. A relative path in one, such as in `NODE_OPTIONS`, starts at the build folder of the app.

## When an app sleeps

After `idle_timeout` (10 minutes) without a request for the worker, an open answer or `waitUntil` work. The worker
says when that work begins and ends (protocol 5). Then the app hears SIGTERM and gets `drain`, as at a stop of the
server, and a request that comes meanwhile starts a new one.

Files, and prerendered pages that never change, do not wake an app and do not keep it awake. In this phase all
other pages do, although they are in the cache: those with a time (`revalidate = 60`), and those that the app
revalidated since the build. So a blog with timed pages stays awake as long as it has visitors. Serving these from
Rust is Phase 3 (CAC-2, CAC-3).

A client that leaves ends its request, also when the handler goes on for a while. Work that must finish after that
belongs in `after()` or `waitUntil`.

What sleep takes away: everything in the memory of the worker, such as a counter, a timer or an interval. An app
with timers needs `always_on = true`. APP-6 is P1, but without it such an app could not move to `serve`, and the
risks of the PRD name it as the fallback for Phase 2.

Programs that a worker started end with it: they get SIGTERM, and SIGKILL after a second. Otherwise each sleep
could leave some behind. When the server stops before a worker is ready, they get SIGKILL
at once. A program in a process group of its own (`detached: true`) goes on, and
when it kept the output of its worker, the server passes that on until the program ends.

An app that sets `NEXT_MANUAL_SIG_HANDLE` in its `env_file` ends its worker itself, as under `next start`, and has
`drain_timeout` for that. It does not decide when the server stops. Without the variable, a handler for SIGTERM is
called but not waited for when it is asynchronous. That is so under `start` too.

In a container the server can be the first process. It then also notes the end of the programs that a worker left
behind, but not of those in a process group of their own: for these, run the container with an init
(`docker run --init`). The same holds for programs that end while the worker still runs. `next start` as the first
process has this too: Node does not note the end of processes that it did not start.

While the server stops, the private addresses stay open until all workers have ended, so that open answers and
background work can still get files and pages of their own app that need no worker.

A build has its own copy of the worker. One of protocol 4 still works, but does not say when it has `waitUntil`
work: such an app can fall asleep during that work, and then has `drain_timeout` for it. It also
still expands a `$` in the `env_file`, and does not wait for an app with `NEXT_MANUAL_SIG_HANDLE`. Build it again.

## When an app fails

A crashed worker starts again at the next request, after 100 ms, then 200 ms, and so on up to 5 s. While that pause
is short, requests wait. When it is longer than 1 s, they get 503 at once until it is over: the state `failed`. `next-rs start` has no such state; there requests always wait, as before.
At most `queue_limit` requests of an app wait for its worker; others get 503.

An error in the config, in an `env_file` or in one build keeps the whole server from starting, with the name of the
app. Two apps cannot have the same build folder, also not through a link, and
no cached page or `fetch` value of a build can be a link to that of another, also not a hard one (`cp -al`) or
one that leads nowhere yet, because a worker writes
there. A build without its `worker.mjs` is an error too.
