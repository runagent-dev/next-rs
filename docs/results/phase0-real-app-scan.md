# Phase 0: which routes of real apps could be compiled (CMP-1)

`next-rs analyze` on 24 apps from 21 open-source repositories, pinned by commit in
[compat/real-apps.json](../../compat/real-apps.json). Run on 2026-12-24. Repeat it with
`node scripts/scan.mjs run docs/results/phase0-real-app-scan.md`, which rewrites the table; the raw
report of each app, with a reason and a place for every rejection, goes to `target/scan/`.

## What it says about the Phase 0 decision

The PRD removes Phase 7 if fewer than 30% of dynamic routes could compile, and Phase 6 if fewer
than 30% could use the mixed renderer.

- **Tier 3 (native, Phase 7): far below 30%.** 1.4% of dynamic routes, and 3% if every package of the
  app's own monorepo compiled too. Almost every route imports an npm package (validation, database,
  auth) somewhere below it.
- **Tier 2 (mixed renderer, Phase 6): passes, but the bar is low.** Nearly every dynamic page
  qualifies, because one component that compiles is enough. The share of components that compile
  (about two thirds) says more. It does not say how much CPU they use; PERF-12 needs a measurement.

Decided on 2026-12-24: Phase 7 is removed ([0002](../decisions/0002-drop-native-routes.md)), Phase 6 stays.

## Results

<!-- scan:start -->
| App | Tier 3: dynamic routes | Tier 3, best case | Tier 2 or 3: dynamic pages | Components that compile |
| --- | --- | --- | --- | --- |
| [boxyhq/saas-starter-kit](https://github.com/boxyhq/saas-starter-kit/tree/abc9b686823cbfb4973c79bc36fea37a3244be6c) | 1 of 68 (1.5%) | 1 of 68 (1.5%) | 26 of 26 (100%) | 643 of 1090 (59%) |
| [calcom/cal.com/apps/web](https://github.com/calcom/cal.com/tree/ae027bb70e694e2d2c44569f398d6cbcee0389b1) | 2 of 158 (1.3%) | 39 of 158 (24.7%) | 78 of 78 (100%) | 2443 of 3983 (61.3%) |
| [civitai/civitai](https://github.com/civitai/civitai/tree/34e5842ae738993114316196129605bd7720ecc9) | 5 of 556 (0.9%) | 7 of 556 (1.3%) | 257 of 257 (100%) | 280570 of 412856 (68%) |
| [documenso/documenso/apps/openpage-api](https://github.com/documenso/documenso/tree/1af80278910157ec04783552cfeafd2ce017fbad) | 8 of 19 (42.1%) | 8 of 19 (42.1%) | – | – |
| [dubinc/dub/apps/web](https://github.com/dubinc/dub/tree/d491d094ff6d0285916338ce9df27a21690df4e8) | 0 of 230 (0%) | 0 of 230 (0%) | 18 of 20 (90%) | 579 of 673 (86%) |
| [elie222/inbox-zero/apps/web](https://github.com/elie222/inbox-zero/tree/bc784ce9bf2e63485ff5b02a055b2735f2fc1dd2) | 0 of 413 (0%) | 0 of 413 (0%) | 101 of 101 (100%) | 15554 of 36985 (42.1%) |
| [formbricks/formbricks/apps/web](https://github.com/formbricks/formbricks/tree/e92872ebb847c593989710a51a38a2c4230981a3) | 1 of 485 (0.2%) | 2 of 485 (0.4%) | 101 of 101 (100%) | 6358 of 13936 (45.6%) |
| [ixartz/Next-js-Boilerplate](https://github.com/ixartz/Next-js-Boilerplate/tree/bdb82ed7a8527830f67c11cd9964d57386f30d97) | 0 of 2 (0%) | 0 of 2 (0%) | 1 of 1 (100%) | 5 of 9 (55.6%) |
| [langfuse/langfuse/web](https://github.com/langfuse/langfuse/tree/55f7e1053b71db24a712d01f58a1ace1cd9585d0) | 0 of 173 (0%) | 0 of 173 (0%) | 20 of 20 (100%) | 18701 of 26697 (70%) |
| [lukevella/rallly/apps/web](https://github.com/lukevella/rallly/tree/969fc6ecdbf21f27697ca29260a8a8f0ebbfd07f) | 1 of 63 (1.6%) | 2 of 63 (3.2%) | 45 of 45 (100%) | 3292 of 4302 (76.5%) |
| [mickasmt/next-saas-stripe-starter](https://github.com/mickasmt/next-saas-stripe-starter/tree/c6df229ae73c207e87356d5e592779c511a9b56d) | 0 of 25 (0%) | 0 of 25 (0%) | 23 of 23 (100%) | 1395 of 1469 (95%) |
| [midday-ai/midday/apps/dashboard](https://github.com/midday-ai/midday/tree/51587319f26a0ffaa9dfccab1920373cb65689b7) | 1 of 45 (2.2%) | 2 of 45 (4.4%) | 40 of 40 (100%) | 2327 of 5860 (39.7%) |
| [midday-ai/midday/apps/website](https://github.com/midday-ai/midday/tree/51587319f26a0ffaa9dfccab1920373cb65689b7) | 0 of 5 (0%) | 0 of 5 (0%) | – | – |
| [nextjs/saas-starter](https://github.com/nextjs/saas-starter/tree/6e33e58b1e553a41fe22e6b941a7229a002de361) | 0 of 12 (0%) | 0 of 12 (0%) | 8 of 8 (100%) | 201 of 216 (93.1%) |
| [openstatusHQ/openstatus/apps/dashboard](https://github.com/openstatusHQ/openstatus/tree/705729fb6278f25c3e3d457abef384975a259e70) | 0 of 69 (0%) | 1 of 69 (1.4%) | 58 of 58 (100%) | 17030 of 20727 (82.2%) |
| [openstatusHQ/openstatus/apps/web](https://github.com/openstatusHQ/openstatus/tree/705729fb6278f25c3e3d457abef384975a259e70) | 7 of 34 (20.6%) | 8 of 34 (23.5%) | 4 of 4 (100%) | 893 of 935 (95.5%) |
| [papermark/papermark](https://github.com/papermark/papermark/tree/ed19717ec02a1ac79aecf5569159aa9d2d869312) | 4 of 291 (1.4%) | 4 of 291 (1.4%) | 6 of 6 (100%) | 71 of 120 (59.2%) |
| [payloadcms/website](https://github.com/payloadcms/website/tree/b84732fc8bc1904ff67dd0b8eae839852029270c) | 4 of 57 (7%) | 4 of 57 (7%) | 43 of 43 (100%) | 5554 of 6641 (83.6%) |
| [shadcn-ui/taxonomy](https://github.com/shadcn-ui/taxonomy/tree/298a8857c7128a0d121e7f699dfd729f23b3966d) | 0 of 8 (0%) | 0 of 8 (0%) | 1 of 1 (100%) | 11 of 19 (57.9%) |
| [supabase/supabase/apps/docs](https://github.com/supabase/supabase/tree/b904e1ac8160403bb4b184ef1a6a12a15c75c79a) | 0 of 10 (0%) | 1 of 10 (10%) | – | – |
| [supabase/supabase/apps/www](https://github.com/supabase/supabase/tree/b904e1ac8160403bb4b184ef1a6a12a15c75c79a) | 4 of 35 (11.4%) | 7 of 35 (20%) | 13 of 13 (100%) | 437 of 564 (77.5%) |
| [umami-software/umami](https://github.com/umami-software/umami/tree/71b7be542490e6b7b342e4cf6873af592fbc1833) | 2 of 228 (0.9%) | 2 of 228 (0.9%) | 64 of 64 (100%) | 6300 of 12226 (51.5%) |
| [vercel/chatbot](https://github.com/vercel/chatbot/tree/a8989b522fa3672a2ae52f053105e40993b36ca1) | 2 of 13 (15.4%) | 2 of 13 (15.4%) | 2 of 2 (100%) | 612 of 672 (91.1%) |
| [vercel/commerce](https://github.com/vercel/commerce/tree/f7521d57d29f0eb3d23c1399cf9bb299d61fcd21) | 1 of 6 (16.7%) | 1 of 6 (16.7%) | 5 of 5 (100%) | 137 of 158 (86.7%) |
| **All apps, pooled** | 43 of 3005 (1.4%) | 91 of 3005 (3%) | 914 of 916 (99.8%) | 363113 of 550138 (66%) |
| **Median app** | 0.9% | | 100% | 70% |
<!-- scan:end -->

## Limits

- **Source only.** Dependencies are not installed and nothing is built. Generated code (Prisma
  clients, for example) is missing and counts against tier 3 only.
- **Strict on tier 3.** Any npm package reached from a route blocks it, even if the route uses only
  a part that would compile, or tree shaking would drop the import. "Best case" relaxes this for
  the app's own monorepo, not for npm.
- **Static or dynamic is an estimate.** It equals `next build` on our fixture
  (`fixtures/analyze/tiers`), but a dynamic API inside an npm package is not seen, and one in a
  shared file counts even if the route does not call it. `cacheComponents` is not modelled.
- **Components are counted once per route that loads them**, so shared ones weigh more. A component
  that is loaded but not rendered counts too.
- **Not only 16.5.** Some apps use Next.js 13 to 15.
- Middleware, metadata files and custom `pageExtensions` are not covered.
