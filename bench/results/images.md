# Images: next-rs against `next start`

`next/image` (CAC-7) at commit `b637b12`, Next.js 16.5.3, Node v22.23.4, on 2026-12-26.

**Read these first**
- The servers had 2 CPUs of a machine that also did other work: the load average was about 10 to 23 on 24
  CPUs. Compare the two servers with each other, and do not quote the absolute numbers.
- The pictures are made by a program: large shapes with a fine texture. Photos can give other sizes.

## Making an image

12 JPEG files of 3000x2000 pixels, each made 1080 pixels wide at quality 75, 4 requests at a time, with an
empty cache. 5 runs in turns; the median and the range. Raw numbers:
[images-b637b12.json](images-b637b12.json), from `node bench/images.mjs run --runs 5`.

| | next start | next-rs |
| --- | --- | --- |
| avif: ms until an image is there | 4086 (3942–4173) | 2713 (2643–2751) |
| avif: CPU ms for each image | 2033 (2012–2106) | 1353 (1318–1375) |
| avif: kB of an image | 109 (109–109) | 160 (160–160) |
| avif: most MiB meanwhile | 437 (366–472) | 87 (86–89) |
| webp: ms until an image is there | 777 (729–831) | 706 (699–724) |
| webp: CPU ms for each image | 384 (375–415) | 354 (348–358) |
| webp: kB of an image | 200 (200–200) | 200 (200–200) |
| webp: most MiB meanwhile | 403 (357–426) | 87 (68–92) |
| jpeg: ms until an image is there | 929 (913–952) | 1105 (1099–1119) |
| jpeg: CPU ms for each image | 468 (457–483) | 553 (543–565) |
| jpeg: kB of an image | 174 (174–174) | 174 (174–174) |
| jpeg: most MiB meanwhile | 430 (388–431) | 84 (75–88) |
| MiB 5 s later | 429 (388–431) | 9 (9–12) |

**Where next-rs loses**
- An AVIF has 47% more bytes than that of `next start` here. With 2 CPUs, an image of this size gets the
  fast preset of our encoder; with more CPUs it gets the one that makes smaller files.
- A JPEG takes 18% more CPU time. Only browsers without WebP get one.

Next.js makes an image in the process of the app and keeps the memory. We make it in a process that ends.

## Sending an image that is kept

A page and 4 small optimized images, 3 runs of 5 s. Raw numbers:
[images-kept-b637b12.json](images-kept-b637b12.json), from `node bench/run.mjs run --apps images --runs 3`.

| | next start | next-rs balanced |
| --- | --- | --- |
| Requests per second, 20 users | 1709 (1701–1711) | 13610 (13182–13734) |
| Requests per second, 200 users | 2181 (2153–2229) | 12544 (11857–12687) |
| CPU per request, 20 users, ms | 0.68 (0.68–0.69) | 0.14 (0.14–0.15) |
| Memory while busy, MiB | 162 (161–173) | 19 (19–19) |

The images app in [phase1.md](phase1.md) sent its files as they are, because next-rs had no optimizer then.
