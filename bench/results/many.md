# 20 apps: one next-rs server against 20 times `next start`

The raw numbers are in [many-eba2857.json](many-eba2857.json); `node bench/many.mjs report <file>` prints
the table and the list below it again.

**Read these first**
- Five small apps of our own, four copies of each, not 20 real ones. A larger app needs more memory in its
  worker and more time to wake.
- The copies of an app share pages of files in memory, which PSS divides among them. That helps the 20 processes
  of `next start` more than it helps next-rs.
- The load came from the same machine, which also did other work. Compare the systems with each other, and do not
  quote the absolute numbers.
- The saving comes from sleep. With all 20 apps in use at the same time, next-rs has 20 workers too; that case is
  not measured here.

**Where next-rs loses**
- The two busy apps had a p95 latency of 28 ms, against 21 ms on `next start`. Two things are not equal there:
  next-rs had its `balanced` memory profile, which costs CPU, and its workers had just started, while `next start`
  had already served one round of the same load. We did not measure how much each of them explains.
- The wakes are kind to next-rs: one app at a time, a few seconds after its last use, so that its files are still
  in the memory of the system. After hours, or with several apps that wake at once on 2 CPUs, it can take longer.
- A request that wakes an app waits for about half a second. `next start` never sleeps, so it has no such wait.

| | Measure | Measured | Required | Goal | |
| --- | --- | --- | --- | --- | --- |
| PERF-1 | Memory with 2 active apps, as a share of `next start` | 10% (101 (101–101) MiB against 1045 (1039–1077) MiB) | ≤ 50% | ≤ 25% | goal met |
| PERF-1 | The same, when the idle apps of `next start` never had a request | 11% (against 907 (900–909) MiB) | ≤ 50% | ≤ 25% | goal met |
| PERF-2 | Memory of the server while all apps sleep | 10 MiB (10.3 (10.2–10.5) MiB) | ≤ 150 MiB | ≤ 80 MiB | goal met |
| PERF-7 | p95 time to the first byte of a request that wakes an app | 655 ms (median 552, highest 671 ms, 60 wakes) | ≤ 1500 ms | ≤ 500 ms | met |

- Date: 2026-12-26T15:58:17.116Z. Commit: `eba2857`. Next.js 16.5.3, Node v22.23.4.
- Machine: Intel(R) Xeon(R) Silver 4116 CPU @ 2.10GHz, Linux 6.8.0-51-generic, 125 GiB. The servers had CPUs 0,1; the load came from other cores of the **same** machine. Load average before each case: 18.8 to 40.5, which includes the case before.
- 20 apps: 5 kinds, 4 copies of each. blog-1 and dashboard-1 had 15 requests per second each. 5 runs, in turns; medians, with the range in parentheses.
- next-rs had its default settings, except idle_timeout = "2s" to keep the test short (default 10 minutes).
- p95 latency of the active apps: next start 21 ms, next-rs 28 ms.
- As the cgroup counts it, with file cache: next start 1069 MiB, next-rs 90 MiB with 2 active apps and 5 MiB asleep.
- The next-rs server before any request: 9 MiB.
- Failed requests: 0.
