# 0003: `next/image` in Rust, one process per image

Status: moved ahead of Phase 2 by the owner on 2026-12-25; the owner decides on it with the pull request

## Context

The PRD plans the image optimizer (CAC-7, SEC-7) for Phase 3. Without it, every app that uses
`next/image` needs a change in next.config, so an app is not a drop-in on next-rs.

`next start` uses sharp: libvips and its C libraries, in the process of the app. Decoded pixels stay
in the memory of that process, and a file that is made to break a decoder breaks the app.

## Decision

- The server checks the request, gets the source, and keeps the result, in Rust. No worker runs, except
  when the app itself makes the image.
- **Each image is made in a process of its own**: the same binary with a hidden command. It gets the
  source on standard input, no environment and at most 4 GiB of address space, and it cannot open files or connections.
  It ends when it has used too much processor time (`imgOptTimeoutInSeconds`, twice for each thread, and
  six times for an AVIF).
  Time on the clock would punish images for a busy machine. Its memory goes back to the system.
- As many images at a time as there are processors, but never more than 4 (`imgOptConcurrency` changes
  it). The processes have a low priority, so that requests go first.
- The codecs are crates that `cargo` builds with a C compiler. No sharp, no system library, no nasm or
  cmake. Everything that reads a file from outside is Rust; the C code only writes pixels we decoded.
- Results stay in `.next-rs/cache/images`, also after a restart.

## The codecs

Chosen by a comparison with sharp 0.35.6 on 33 images at 3 widths. Versions are pinned. A second review
ran unusual and harmful files through both.

| | Crate | Licence |
| --- | --- | --- |
| Read JPEG | zune-jpeg | MIT, Apache-2.0 or Zlib |
| Read PNG, WebP, GIF | png, image-webp, gif | MIT or Apache-2.0 |
| Read AVIF | heifer | MIT or Apache-2.0 |
| Color profiles | moxcms | BSD-3-Clause or Apache-2.0 |
| Shrink | fast_image_resize | MIT or Apache-2.0 |
| Write WebP | webpx, with libwebp 1.6 (C) | MIT or Apache-2.0; BSD-3-Clause |
| Write JPEG | mozjpeg (C) | IJG, Zlib and BSD-3-Clause |
| Write AVIF | heifer-av1-enc, avif-serialize | MIT or Apache-2.0; BSD-3-Clause |
| Write PNG, GIF | quantizr with png, gif | MIT |

- The IJG licence is permissive, but asks for the sentence about the Independent JPEG Group that is in
  the README. sharp has the same code. mozjpeg-rs (BSD-3-Clause) could replace it, but was slower.
- Refused for their licence: libimagequant (GPL), and rav1d-safe, zenwebp, zenjpeg, zenquant, zenrav1e and
  zenavif (AGPL or commercial).
- Refused for other reasons: libaom needs cmake. ravif took more than 5 times as long as sharp.
- **heifer is the weakest choice.** It is a few months old and has few users. It has no unsafe code, so
  the risk is a wrong picture or a project that ends, not a break-in. ravif can replace its encoder.

Chromium 149 shows our files as sharp does (24 images in 4 formats, 2026-12-26). Firefox and Safari were not
tried.

## Differences from `next start`

The picture is the same to the eye, but not its bytes: our encoders are not those of sharp. The ETag
therefore differs too. `compat/server/images.test.mjs` compares the pictures and everything else.

- The size of an AVIF differs from that of sharp. For 8 photos ([measured](../../bench/results/images.md)) ours
  had 8 to 11% fewer bytes. At the same PSNR they would have 4 to 6% fewer, at the same SSIM 8 to 10% more. It
  takes 2 to 3 times the processor time of sharp, once for each kept image. An image with more than a million
  pixels for each thread (half as many with transparency) gets the fast preset of our encoder: the size of
  sharp's file, 12% more at the same SSIM, and 0.8 times its processor time. A picture with much noise can be
  up to about 45% larger (47% in [one measurement](../../bench/results/images-b637b12.json)). The preset `Slow` took a minute or more for one image. In a page of text, ours is a
  little worse as well. Its quality setting is a fit to measurements, so single images can be much smaller or
  larger than those of sharp.
- A JPEG whose horizontal sampling has a factor of 3 is not optimized. Such files are rare.
- A CMYK JPEG without a profile gets its colors from a formula that was fitted to what sharp makes.
- An image of the app that is larger than `maximumResponseBody` gets the answer 413. `next start` never
  answers.
- A rewrite that leads an image back to the optimizer is refused.
- An SVG that is kept stops coming when `dangerouslyAllowSVG` is turned off. `next start` still sends it.
- An address with a wrong `%` gets the answer 400, and a method that the source refuses gets 405. `next start`
  says 500 to both.
- The app has 5 minutes to send the headers of an image, and then 1 minute for the image. After that everybody who
  waits gets an error, and the next request tries again. `next start` waits without a limit, so an answer that
  never comes blocks the image until a restart.
- The log leaves out the query and the password of an address: they can be secrets.
- At most 1024 images can be in the making. More get the answer 503. `next start` has no limit. Images of other
  servers count too, so many slow ones can keep new images of the app away for some seconds. Kept images still
  come.
- A PNG with much noise and a small detail in another color can be 2 to 3 times as large as without the detail: the
  search for fewer colors stops before it loses that color.
- When `.next-rs/cache/images` is a link that leaves the build, no image is kept (SEC-4), and the log says so.
- `images.customCacheHandler` has no effect; the build says so.
- `experimental.imgOptSafeMode` only leaves out AVIF, as it does in Next.js. Its other encoder does not
  exist here.
- When something from outside ends the process of an image, the original goes out and is kept for 10
  seconds only.
- A self-signed certificate in `NODE_EXTRA_CA_CERTS` works for the server that has it only when it does
  not say that it is a certificate authority.

## Consequences

- A process costs a few milliseconds for each image that is made. A kept image costs none.
- A decoder that someone takes over is still a process of the same user, but a filter for system calls (seccomp,
  with the crate `seccompiler` of Firecracker's makers, Apache-2.0 or BSD-3-Clause) leaves it only memory without
  code, threads, and what is open already. It can send no signal to the server and read no memory of another
  process. It still has the files that whoever started the server left open for it; the server itself leaves
  none. Where the system refuses the filter, images are made without it, and the log says so.
- **An image that the app makes is for everybody, as in `next start`.** The app gets no cookie and no
  authorization, but it gets the address of the visitor who came first. `private` and `no-store` of the source do
  not count. An app must not make images for one visitor behind `next/image`.
- `maximumDiskCacheSize` is a limit for each server. Servers that share a folder can use more together: each
  counts what it wrote or read itself, and what was there when it started.
- A kept image is read into memory for each request, as in `next start`.
- WebP, AVIF, interlaced PNG and progressive JPEG are decoded whole. A file of 38 bytes that says it has
  268 million pixels, the limit of Next.js, needs 1.8 GB for some seconds, and sharp 0.2 GB.
  A WebP near that limit can take longer than the time limit, and then the original goes out: only
  libwebp can shrink while it decodes, and we do not give it files from outside.
  `experimental.imgOptMaxInputPixels` lowers the limit.
- We follow the security fixes of the codec crates ourselves. `scripts/audit.mjs` fails a check of each
  pull request, and a daily run, when a crate or npm package has a known vulnerability (SEC-10).
