# Phase 1: the worker on Bun

The raw numbers are in [phase1-bun-147eb42.json](phase1-bun-147eb42.json); `node bench/run.mjs report <file>`
prints these tables again. Shares are of `next start` on **Node**.

**Read these first**
- The load came from the same machine as the servers, which also did other work: the load average before
  a case was 4.2 to 11.8. Compare the systems with each other, and do not quote the absolute numbers.
- Three small apps of our own, and three runs of each case. The apps `static` and `images` are left
  out, because they start no worker.

**What they say**
- next-rs on Bun serves 1.5 to 4.8 times the requests per second of `next start` on Node, and up to
  3.2 times those of next-rs on Node. Most of that is Bun: `next start` on Bun gains 1.4 to 2.7 times.
- PERF-5 (at least 95% of the requests per second) and PERF-6 (at most 5 ms more p95 latency) are met.

**Where Bun loses**
- Memory while busy is 107–110% of `next start` on blog and dashboard, where next-rs on Node needs
  82–84%. That meets PERF-3 (at most 120%), but it is no saving.
- The profiles `compact` and `balanced` do nothing on Bun, so PERF-9 (at most 60% after load) is not
  met on blog (107%) and dashboard (103%). **For the least memory, use Node with `balanced`.**

## All tables

- Date: 2026-12-25T17:02:05.957Z. Commit: `147eb42`. Next.js 16.5.3, Node v22.23.4, Bun 1.5.0.
- Machine: Intel(R) Xeon(R) Silver 4116 CPU @ 2.10GHz, Linux 6.8.0-51-generic, 125 GiB. The server had CPUs 0,1; the load came from other cores of the **same** machine. Other work on it before each case: load average 4.2 to 11.8, which includes the case before.
- 3 runs for each case, in turns, 4 s for each load. Cells show the median, the range, and the median as a share of `next start`.
- Failed requests: none.

### Memory while busy (PERF-3), MiB of PSS, the median of samples each 0.5 s under load

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 181 (159–187) | 134 (134–140), 74% | 151 (150–154), 83% | 123 (122–126), 68% |
| blog | 191 (184–201) | 161 (153–169), 84% | 232 (228–233), 121% | 206 (201–212), 107% |
| dashboard | 199 (196–207) | 163 (161–175), 82% | 238 (234–255), 120% | 218 (204–224), 110% |

### The highest of these samples, MiB of PSS

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 205 (185–205) | 150 (150–153), 73% | 163 (161–179), 80% | 144 (140–146), 70% |
| blog | 201 (198–221) | 190 (183–216), 95% | 277 (267–284), 138% | 253 (249–270), 126% |
| dashboard | 220 (216–240) | 208 (195–220), 94% | 303 (283–310), 138% | 285 (272–310), 130% |

### Memory 5 s after the load (PERF-9), MiB of PSS

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 203 (185–205) | 148 (147–151), 73% | 138 (136–139), 68% | 108 (101–124), 53% |
| blog | 201 (197–221) | 187 (181–215), 93% | 243 (241–250), 121% | 215 (174–223), 107% |
| dashboard | 220 (216–241) | 208 (192–218), 95% | 262 (242–267), 119% | 226 (200–232), 103% |

### Memory while busy as the cgroup counts it, with file cache, MiB

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 187 (163–192) | 135 (134–141), 72% | 116 (114–118), 62% | 87 (86–90), 46% |
| blog | 196 (189–207) | 161 (154–170), 82% | 196 (192–197), 100% | 167 (163–173), 85% |
| dashboard | 203 (200–210) | 162 (160–174), 80% | 201 (196–218), 99% | 179 (165–186), 88% |

### Memory 5 s after the load as the cgroup counts it, MiB

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 208 (190–210) | 148 (146–151), 71% | 102 (99–104), 49% | 71 (64–87), 34% |
| blog | 206 (202–226) | 188 (181–217), 91% | 206 (204–214), 100% | 177 (136–185), 86% |
| dashboard | 224 (219–245) | 208 (191–218), 93% | 224 (204–229), 100% | 187 (160–193), 84% |

### p95 latency of a dynamic route at 30 requests/s (PERF-6), ms

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 5.49 (4.64–5.92) | 4.54 (4.28–5.21), 83% | 2.26 (2.24–2.42), 41% | 2.45 (2.26–2.96), 45% |
| blog | 16.33 (16.30–19.02) | 16.41 (15.38–16.84), 100% | 8.43 (7.88–8.46), 52% | 9.39 (8.69–10.04), 58% |
| dashboard | 26.01 (24.69–28.69) | 24.40 (23.76–25.38), 94% | 17.37 (16.89–18.26), 67% | 18.18 (16.25–20.36), 70% |

### Median latency of a dynamic route at 30 requests/s, ms

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 3.78 (3.70–3.85) | 3.15 (3.09–3.27), 83% | 1.43 (1.41–1.53), 38% | 1.61 (1.56–1.74), 43% |
| blog | 11.24 (11.19–11.25) | 10.61 (9.70–10.63), 94% | 5.87 (5.73–5.97), 52% | 5.89 (5.18–6.04), 52% |
| dashboard | 14.68 (14.54–14.99) | 14.07 (13.07–15.58), 96% | 12.78 (12.52–13.24), 87% | 13.10 (11.29–13.11), 89% |

### Requests per second with 20 users

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 907 (669–919) | 1360 (1347–1385), 150% | 2454 (2433–2518), 271% | 4290 (4150–4293), 473% |
| blog | 555 (526–562) | 781 (760–783), 141% | 1201 (1157–1256), 216% | 1618 (1585–1625), 291% |
| dashboard | 122 (121–123) | 142 (131–151), 117% | 209 (209–221), 172% | 218 (213–226), 179% |

### CPU per request with 20 users, ms

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 1.41 (1.38–1.95) | 1.07 (1.03–1.07), 76% | 0.65 (0.64–0.65), 46% | 0.41 (0.41–0.41), 29% |
| blog | 2.42 (2.38–2.53) | 1.86 (1.84–1.91), 77% | 1.25 (1.20–1.27), 51% | 1.02 (0.99–1.02), 42% |
| dashboard | 9.65 (9.40–9.70) | 8.72 (8.10–9.18), 90% | 6.20 (5.93–6.31), 64% | 5.91 (5.84–6.20), 61% |

### Requests per second with 100 users

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 986 (612–1044) | 1564 (1538–1568), 159% | 2691 (2658–2768), 273% | 4728 (4648–4734), 479% |
| blog | 645 (633–654) | 866 (852–871), 134% | 1307 (1266–1320), 203% | 1715 (1674–1756), 266% |
| dashboard | 126 (120–129) | 141 (138–150), 112% | 204 (202–228), 162% | 215 (210–215), 171% |

### CPU per request with 100 users, ms

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 1.18 (1.11–1.89) | 0.90 (0.89–0.91), 76% | 0.46 (0.45–0.47), 39% | 0.36 (0.35–0.36), 30% |
| blog | 1.96 (1.91–2.02) | 1.56 (1.55–1.60), 80% | 1.18 (1.17–1.19), 60% | 0.92 (0.90–0.95), 47% |
| dashboard | 8.96 (8.93–9.28) | 8.23 (7.78–8.35), 92% | 5.60 (5.54–5.96), 62% | 5.45 (5.41–5.65), 61% |

### Requests per second with 200 users

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 1064 (791–1102) | 1714 (1659–1720), 161% | 2799 (2744–2821), 263% | 4672 (4667–4744), 439% |
| blog | 691 (673–698) | 931 (897–941), 135% | 1328 (1319–1346), 192% | 1767 (1763–1805), 256% |
| dashboard | 140 (134–142) | 139 (138–150), 99% | 201 (201–202), 144% | 204 (186–204), 146% |

### CPU per request with 200 users, ms

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 1.10 (1.06–1.43) | 0.83 (0.81–0.84), 75% | 0.40 (0.40–0.41), 36% | 0.36 (0.35–0.36), 33% |
| blog | 1.71 (1.70–1.78) | 1.44 (1.41–1.50), 84% | 0.97 (0.93–0.97), 57% | 0.85 (0.83–0.87), 50% |
| dashboard | 7.87 (7.43–8.01) | 7.39 (6.95–7.55), 94% | 5.59 (5.42–5.69), 71% | 5.59 (5.43–5.75), 71% |

### Time until the server is ready, ms

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 364 (359–437) | 25 (25–26), 7% | 269 (254–303), 74% | 25 (25–31), 7% |
| blog | 427 (413–485) | 27 (25–31), 6% | 259 (253–267), 61% | 26 (26–27), 6% |
| dashboard | 424 (407–464) | 26 (25–26), 6% | 274 (265–278), 65% | 31 (25–31), 7% |

### Time of the first request after that, which wakes the worker of next-rs, ms

| App | next start | next-rs performance | next start on Bun | next-rs on Bun |
| --- | --- | --- | --- | --- |
| api | 230 (228–314) | 265 (255–283), 115% | 306 (297–307), 133% | 157 (154–187), 68% |
| blog | 306 (296–346) | 384 (372–400), 125% | 316 (289–321), 103% | 299 (286–304), 98% |
| dashboard | 359 (313–395) | 404 (387–480), 113% | 319 (315–332), 89% | 347 (342–367), 97% |

