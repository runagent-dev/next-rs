# Phase 1: next-rs against `next start`

The raw numbers are in [phase1-e880870.json](phase1-e880870.json); `node bench/run.mjs report <file>`
prints these tables again.

**Read these first**
- The load came from the same machine as the servers, not from a second one as the PRD wants. The
  machine also did other work: the load average before a case was 4.3 to 19.3. Compare the systems
  with each other, and do not quote the absolute numbers.
- Five small apps of our own, not real ones.

| Requirement | Required | Measured, as a share of `next start` | |
| --- | --- | --- | --- |
| PERF-3 memory while busy, `performance` | ≤ 120% | api 74%, blog 82%, dashboard 81%, images 18%, static 16% | met |
| PERF-9 memory after load, `balanced` | ≤ 60% | api 34%, blog 42%, dashboard 47%, images 19%, static 17% | met |
| PERF-6 extra p95 latency, `performance` | ≤ 5 ms | api +0.5 ms, blog −2.0 ms, dashboard −0.8 ms | met |
| PERF-4 static requests per second | ≥ 3× | static 9.7× to 12.8×, images (its pages and files) 3.7× to 5.0× | met |
| PERF-5 dynamic requests per second, `performance` | ≥ 95% | api 151–159%, blog 137–144%, dashboard 103–115% | met; the goal of 120% not on dashboard |

**Where next-rs loses**
- `balanced` and `compact` pay for their small heaps with CPU. On dashboard they need 13–40% more CPU
  per request and serve 1–12% fewer requests; on blog they need up to 22% more CPU.
- The first request that wakes the worker takes 101–149% of the time that the first request takes on
  `next start`. The server itself is ready in about 30 ms instead of about 440 ms.
- p95 latency of api is 3–18% higher, under 1 ms.

## All tables

- Date: 2026-12-24T23:48:32.951Z. Commit: `e880870`. Next.js 16.5.3, Node v22.23.4.
- Machine: Intel(R) Xeon(R) Silver 4116 CPU @ 2.10GHz, Linux 6.8.0-51-generic, 125 GiB. The server had CPUs 0,1; the load came from other cores of the **same** machine. Other work on it before each case: load average 4.3 to 19.3, which includes the case before.
- 5 runs for each case, in turns, 4 s for each load. Cells show the median, the range, and the median as a share of `next start`.
- Failed requests: none.

### Memory while busy (PERF-3), MiB of PSS, the median of samples each 0.5 s under load

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 182 (173–193) | 136 (132–143), 74% | 60 (60–61), 33% | 52 (52–53), 29% |
| blog | 188 (182–196) | 154 (140–162), 82% | 73 (72–74), 39% | 63 (62–65), 34% |
| dashboard | 205 (195–229) | 166 (160–177), 81% | 81 (77–83), 40% | 70 (68–72), 34% |
| images | 108 (105–110) | 20 (18–22), 18% | 19 (18–21), 18% | 19 (18–20), 18% |
| static | 113 (112–149) | 18 (17–20), 16% | 18 (17–19), 16% | 19 (16–19), 16% |

### The highest of these samples, MiB of PSS

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 196 (189–198) | 156 (145–160), 79% | 68 (67–71), 35% | 60 (60–61), 31% |
| blog | 207 (199–289) | 188 (176–199), 91% | 86 (85–87), 41% | 78 (76–79), 38% |
| dashboard | 229 (221–240) | 197 (181–204), 86% | 108 (101–111), 47% | 95 (93–96), 41% |
| images | 130 (111–136) | 27 (26–34), 21% | 26 (24–28), 20% | 26 (23–35), 20% |
| static | 136 (125–161) | 26 (24–28), 19% | 24 (23–28), 18% | 25 (24–29), 19% |

### Memory 5 s after the load (PERF-9), MiB of PSS

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 198 (190–202) | 154 (145–160), 78% | 68 (67–74), 34% | 61 (59–61), 31% |
| blog | 208 (200–290) | 190 (175–199), 91% | 87 (85–89), 42% | 79 (77–80), 38% |
| dashboard | 230 (221–240) | 198 (180–204), 86% | 108 (102–111), 47% | 96 (91–96), 42% |
| images | 132 (112–137) | 26 (25–32), 20% | 25 (23–28), 19% | 25 (22–34), 19% |
| static | 138 (127–162) | 25 (23–27), 18% | 23 (22–28), 17% | 24 (24–28), 18% |

### Memory while busy as the cgroup counts it, with file cache, MiB

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 186 (177–197) | 135 (131–143), 72% | 58 (57–58), 31% | 49 (48–49), 26% |
| blog | 192 (186–200) | 153 (139–161), 80% | 69 (68–70), 36% | 60 (58–62), 31% |
| dashboard | 207 (197–232) | 164 (158–175), 79% | 76 (72–78), 37% | 65 (62–66), 31% |
| images | 110 (107–111) | 21 (19–24), 20% | 20 (18–23), 19% | 20 (18–20), 18% |
| static | 115 (114–152) | 19 (16–22), 16% | 18 (17–20), 16% | 19 (15–19), 17% |

### Memory 5 s after the load as the cgroup counts it, MiB

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 200 (192–205) | 152 (143–159), 76% | 63 (62–69), 32% | 55 (53–56), 28% |
| blog | 211 (203–295) | 189 (174–198), 90% | 82 (81–84), 39% | 74 (72–75), 35% |
| dashboard | 231 (223–242) | 195 (177–201), 84% | 102 (96–106), 44% | 89 (85–90), 39% |
| images | 132 (112–138) | 27 (26–35), 20% | 25 (22–29), 19% | 25 (21–37), 19% |
| static | 139 (127–164) | 26 (23–29), 19% | 23 (22–29), 16% | 24 (23–29), 17% |

### p95 latency of a dynamic route at 30 requests/s (PERF-6), ms

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 5.12 (4.86–5.80) | 5.61 (4.68–7.09), 109% | 6.02 (4.76–6.87), 118% | 5.29 (4.92–7.12), 103% |
| blog | 17.04 (16.27–20.02) | 15.01 (13.72–15.92), 88% | 17.65 (16.90–18.69), 104% | 17.67 (17.14–18.55), 104% |
| dashboard | 23.17 (20.69–24.93) | 22.41 (19.61–24.65), 97% | 22.67 (20.43–23.93), 98% | 23.66 (21.52–24.11), 102% |

### Median latency of a dynamic route at 30 requests/s, ms

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 3.50 (2.49–3.90) | 3.08 (2.40–3.34), 88% | 3.17 (2.83–3.58), 91% | 3.44 (2.72–3.69), 98% |
| blog | 9.96 (9.30–11.76) | 9.01 (7.74–10.16), 90% | 10.96 (8.95–11.41), 110% | 11.85 (9.67–12.56), 119% |
| dashboard | 14.08 (12.60–16.00) | 13.91 (11.70–15.00), 99% | 15.27 (13.19–15.54), 108% | 15.18 (13.92–16.79), 108% |

### Requests per second with 20 users

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 809 (794–849) | 1265 (1238–1325), 156% | 1075 (1050–1121), 133% | 1027 (984–1095), 127% |
| blog | 496 (473–513) | 712 (701–740), 144% | 610 (563–620), 123% | 557 (498–578), 112% |
| dashboard | 114 (108–122) | 131 (127–133), 115% | 113 (108–113), 99% | 107 (102–113), 94% |
| images | 2605 (2565–2824) | 13017 (11371–13718), 500% | 12725 (11385–13446), 489% | 12699 (11584–13711), 488% |
| static | 1361 (1222–1440) | 17369 (15259–17694), 1276% | 16508 (15896–17808), 1213% | 17370 (15583–17824), 1277% |

### CPU per request with 20 users, ms

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 1.56 (1.51–1.59) | 1.15 (1.09–1.16), 73% | 1.33 (1.29–1.38), 85% | 1.40 (1.32–1.45), 90% |
| blog | 2.62 (2.59–2.79) | 2.02 (1.98–2.06), 77% | 2.42 (2.36–2.50), 93% | 2.65 (2.59–2.88), 101% |
| dashboard | 10.10 (9.57–10.35) | 9.31 (8.96–9.42), 92% | 11.43 (11.37–11.62), 113% | 12.33 (11.84–12.39), 122% |
| images | 0.48 (0.46–0.50) | 0.15 (0.14–0.17), 31% | 0.15 (0.14–0.17), 31% | 0.15 (0.14–0.16), 31% |
| static | 0.94 (0.87–1.05) | 0.11 (0.11–0.13), 12% | 0.12 (0.11–0.12), 13% | 0.11 (0.11–0.12), 12% |

### Requests per second with 100 users

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 942 (882–998) | 1495 (1365–1569), 159% | 1275 (1244–1342), 135% | 1233 (1143–1291), 131% |
| blog | 584 (564–604) | 821 (771–855), 141% | 675 (616–704), 116% | 612 (586–644), 105% |
| dashboard | 117 (117–119) | 121 (121–138), 103% | 110 (101–119), 94% | 103 (95–108), 88% |
| images | 3147 (2890–3310) | 11689 (11051–12653), 371% | 12233 (11641–12969), 389% | 12531 (11055–13058), 398% |
| static | 1564 (1521–1673) | 16590 (14919–16982), 1061% | 16416 (14704–17095), 1050% | 16111 (14757–16841), 1030% |

### CPU per request with 100 users, ms

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 1.22 (1.18–1.31) | 0.94 (0.90–1.04), 77% | 1.10 (1.05–1.11), 91% | 1.13 (1.09–1.19), 92% |
| blog | 2.13 (2.03–2.17) | 1.66 (1.60–1.76), 78% | 2.21 (2.06–2.42), 104% | 2.38 (2.28–2.47), 112% |
| dashboard | 9.37 (9.12–9.74) | 9.04 (8.47–9.51), 97% | 11.08 (10.64–12.20), 118% | 12.28 (11.73–12.58), 131% |
| images | 0.40 (0.36–0.41) | 0.16 (0.15–0.17), 41% | 0.16 (0.15–0.16), 39% | 0.15 (0.15–0.17), 39% |
| static | 0.72 (0.69–0.73) | 0.12 (0.11–0.13), 16% | 0.12 (0.11–0.13), 16% | 0.12 (0.12–0.13), 17% |

### Requests per second with 200 users

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 1037 (974–1063) | 1565 (1436–1675), 151% | 1331 (1278–1494), 128% | 1318 (1178–1405), 127% |
| blog | 636 (600–646) | 871 (841–931), 137% | 722 (689–738), 114% | 645 (618–694), 101% |
| dashboard | 119 (111–130) | 128 (119–138), 108% | 107 (103–108), 91% | 107 (81–108), 91% |
| images | 3203 (3074–3216) | 12180 (11297–12944), 380% | 12468 (11511–13234), 389% | 11974 (11292–12375), 374% |
| static | 1694 (1596–1752) | 16432 (14924–17850), 970% | 16647 (13512–17941), 983% | 16515 (13736–17392), 975% |

### CPU per request with 200 users, ms

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 1.13 (1.08–1.17) | 0.89 (0.82–0.95), 79% | 1.07 (0.95–1.15), 94% | 1.06 (1.02–1.17), 93% |
| blog | 1.88 (1.85–1.96) | 1.49 (1.46–1.56), 79% | 2.09 (1.97–2.11), 111% | 2.29 (2.11–2.37), 122% |
| dashboard | 8.88 (8.53–9.40) | 8.04 (7.90–8.26), 90% | 11.54 (10.74–11.71), 130% | 12.41 (11.82–12.74), 140% |
| images | 0.37 (0.36–0.39) | 0.16 (0.15–0.17), 42% | 0.15 (0.15–0.17), 42% | 0.16 (0.15–0.17), 43% |
| static | 0.64 (0.62–0.67) | 0.12 (0.11–0.13), 19% | 0.12 (0.11–0.14), 18% | 0.12 (0.11–0.14), 18% |

### Time until the server is ready, ms

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 435 (422–461) | 27 (25–36), 6% | 27 (26–36), 6% | 26 (25–35), 6% |
| blog | 443 (424–485) | 30 (26–32), 7% | 27 (26–41), 6% | 26 (26–37), 6% |
| dashboard | 447 (382–492) | 26 (25–45), 6% | 31 (26–36), 7% | 31 (25–31), 7% |
| images | 439 (392–496) | 27 (26–35), 6% | 26 (24–31), 6% | 26 (25–31), 6% |
| static | 434 (410–454) | 37 (36–42), 9% | 37 (36–42), 9% | 37 (36–41), 9% |

### Time of the first request after that, which wakes the worker of next-rs, ms

| App | next start | next-rs performance | next-rs balanced | next-rs compact |
| --- | --- | --- | --- | --- |
| api | 264 (239–376) | 266 (257–305), 101% | 337 (311–392), 128% | 343 (328–412), 130% |
| blog | 351 (338–379) | 411 (374–478), 117% | 500 (459–571), 142% | 509 (465–605), 145% |
| dashboard | 357 (314–405) | 471 (438–528), 132% | 527 (498–548), 148% | 531 (462–576), 149% |
| images | 277 (235–303) | 4 (3–6), 1% | 6 (3–9), 2% | 6 (4–9), 2% |
| static | 279 (254–305) | 5 (3–5), 2% | 8 (6–10), 3% | 8 (4–12), 3% |

