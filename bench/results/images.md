# Images: next-rs against `next start`

`next/image` (CAC-7), Next.js 16.5.3, Node v22.23.4, on 2026-12-26. Making images: the code of commit `8fce175`,
measured just before it was committed. Sending kept images: commit `b637b12`.

**Read these first**
- The servers had 2 CPUs of a machine that also did other work: the load average was 31 to 47 on 24
  CPUs while images were made, and 16 to 36 while kept ones were sent. Compare the two servers with each
  other, and do not quote the absolute numbers.
- The pictures are made by a program: large shapes with a fine texture. Photos can give other sizes.

## Making an image

12 JPEG files of 3000x2000 pixels, each made 1080 pixels wide at quality 75, 4 requests at a time, with an
empty cache. 3 runs in turns; the median and the range. Raw numbers:
[images-74ff95a-dirty.json](images-74ff95a-dirty.json), from `node bench/images.mjs run --runs 3`.

| | next start | next-rs |
| --- | --- | --- |
| avif: ms until an image is there | 4383 (4331–4629) | 8769 (8205–10010) |
| avif: CPU ms for each image | 2150 (2108–2319) | 4323 (4097–4413) |
| avif: kB of an image | 109 (109–109) | 148 (148–148) |
| avif: most MiB meanwhile | 428 (420–433) | 108 (104–111) |
| webp: ms until an image is there | 880 (764–1707) | 1242 (1081–1260) |
| webp: CPU ms for each image | 406 (394–430) | 397 (388–405) |
| webp: kB of an image | 200 (200–200) | 200 (200–200) |
| webp: most MiB meanwhile | 422 (420–438) | 81 (75–81) |
| jpeg: ms until an image is there | 1046 (973–1456) | 1402 (1359–1569) |
| jpeg: CPU ms for each image | 498 (478–534) | 608 (604–611) |
| jpeg: kB of an image | 174 (174–174) | 174 (174–174) |
| jpeg: most MiB meanwhile | 442 (435–449) | 70 (70–73) |
| MiB 5 s later | 442 (435–449) | 12 (10–16) |

**Where next-rs loses**
- An AVIF takes twice the CPU time, once for each image that is kept. The fast preset of our encoder took 1353 ms
  ([images-b637b12.json](images-b637b12.json)), but its files of photos are about 11% larger.
- An AVIF of these noisy pictures has 36% more bytes. Photos have fewer than those of
  `next start` (below).
- An image that is made arrived later in the other formats too: 41% for WebP, 34% for JPEG. The processes that make
  images give way to all other work of the machine (`nice 10`), and it was busier than in the run before, where
  WebP arrived 9% sooner than from `next start` with the same code for WebP.
- A JPEG takes 22% more CPU time. Only browsers without WebP get one.

Next.js makes an image in the process of the app and keeps the memory. We make it in a process that ends.

## AVIF of photos

8 photos at quality 75, as a share of what sharp makes with the settings of Next.js. Up to a million pixels for each
thread get the better preset, half as many with transparency. Raw numbers: [avif-0485ff4-dirty.json](avif-0485ff4-dirty.json), from
`node bench/avif.mjs run`, with the Rust code of `0485ff4`, at a load average of about 20. For one
photo of the 24 the size at the same SSIM is an estimate from beyond the largest file that was made.

| Width, threads | Preset | Size | at the same PSNR | at the same SSIM | CPU time | Most CPU, of the limit |
| --- | --- | --- | --- | --- | --- | --- |
| 1200, 1 | thorough | 92% | 96% | 108% | 222% | 4.9 s of 42 s |
| 1920, 3 | thorough | 89% | 94% | 110% | 288% | 13.5 s of 126 s |
| 1920, 1 | fast | 99% | 99% | 112% | 79% | 4.7 s of 42 s |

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
