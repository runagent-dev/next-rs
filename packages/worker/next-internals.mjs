// The one place where the worker uses internals of Next.js (docs/prd.md, rule 3).

/**
 * Sets the globals that every handler expects (`AsyncLocalStorage`, the crypto and date extensions).
 * The build traces this file into the output for adapters (build/adapter/build-complete.ts, 16.5.3),
 * and handlers load it too, but some load a module that needs the globals first.
 */
export function prepare(require) {
  require('next/dist/build/adapter/setup-node-env.external.js');
}

// `revalidatePath` and `revalidateTag` write to `tagsManifest`, the map that Next.js's own cache
// handlers share (server/lib/incremental-cache/tags-manifest.external, 16.5.3). The server must know,
// or it would keep serving the prerender that the build made. The public way is a `cacheHandler`,
// which replaces the whole cache: that is CAC-3 and CAC-4, in Phase 3, and removes this file.

let watched = false;

/**
 * Adds the tags that earlier workers revalidated, then calls `onTag` for each new one. Does nothing
 * until an app loads the module.
 */
export function watchRevalidation(require, earlier, onTag) {
  if (watched) return;
  let manifest;
  try {
    manifest = require('next/dist/server/lib/incremental-cache/tags-manifest.external.js').tagsManifest;
  } catch {
    return; // No output of this app uses it.
  }
  watched = true;
  for (const { tag, ...entry } of earlier) manifest.set(tag, entry);
  const set = manifest.set;
  manifest.set = function (tag, entry) {
    onTag(tag, entry);
    return set.call(this, tag, entry);
  };
}
