// The numbers of the real-app scan (scripts/scan.mjs). Pure functions; tests: scan.test.mjs.

const NPM = /^imports the npm package `(.+)`$/;

/**
 * Counts one app's dynamic routes. `routes` is the report of `next-rs analyze --json`.
 * `workspacePackages` holds the package names of the app's own monorepo. The scan does not install
 * dependencies, so these look like npm packages; nativeBestCase supposes that all of them compile.
 */
export function summarizeApp(routes, workspacePackages) {
  const dynamic = routes.filter((r) => r.rendering === 'dynamic');
  const pages = dynamic.filter((r) => r.kind === 'page');
  const onlyWorkspace = (r) => r.not_native.every(({ message }) => workspacePackages.has(message.match(NPM)?.[1]));
  const sum = (key) => pages.reduce((n, r) => n + r.components[key], 0);
  return {
    dynamic: dynamic.length,
    native: dynamic.filter((r) => r.tier === 'native').length,
    nativeBestCase: dynamic.filter(onlyWorkspace).length,
    pages: pages.length,
    pagesCompiled: pages.filter((r) => r.tier !== 'original').length,
    componentsCompiled: sum('compiled'),
    components: sum('compiled') + sum('ordinary'),
  };
}

function median(values) {
  if (values.length === 0) return null;
  const v = [...values].sort((a, b) => a - b);
  const mid = v.length >> 1;
  return v.length % 2 ? v[mid] : (v[mid - 1] + v[mid]) / 2;
}

/** Pools the apps, and gives the median app too, so that one very large app does not decide. */
export function total(apps) {
  const keys = ['dynamic', 'native', 'nativeBestCase', 'pages', 'pagesCompiled', 'components', 'componentsCompiled'];
  const pooled = Object.fromEntries(keys.map((k) => [k, apps.reduce((n, a) => n + a[k], 0)]));
  const shares = (part, whole) => median(apps.filter((a) => a[whole] > 0).map((a) => a[part] / a[whole]));
  return {
    ...pooled,
    medianNative: shares('native', 'dynamic'),
    medianPagesCompiled: shares('pagesCompiled', 'pages'),
    medianComponentsCompiled: shares('componentsCompiled', 'components'),
  };
}
