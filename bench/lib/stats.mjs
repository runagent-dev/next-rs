// Pure functions for the results. bench/run.mjs does the I/O.

export function percentile(values, p) {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1))];
}

export const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const half = sorted.length >> 1;
  return sorted.length % 2 ? sorted[half] : (sorted[half - 1] + sorted[half]) / 2;
};

/** The table of one measure: a row for each app, with median and range, and the ratio to the baseline. */
export function table(results, measure, { unit = '', digits = 0 } = {}) {
  const systems = [...new Set(results.map((r) => r.system))];
  const apps = [...new Set(results.map((r) => r.app))];
  const values = (app, system) => results.filter((r) => r.app === app && r.system === system).map((r) => r[measure]).filter((v) => v !== undefined && v !== null);
  const rows = apps.map((app) => {
    const base = values(app, systems[0]);
    if (base.length === 0) return undefined;
    const cells = systems.map((system, i) => {
      const all = values(app, system);
      if (all.length === 0) return '–';
      const text = `${median(all).toFixed(digits)}${unit} (${Math.min(...all).toFixed(digits)}–${Math.max(...all).toFixed(digits)})`;
      return i === 0 ? text : `${text}, ${Math.round((median(all) / median(base)) * 100)}%`;
    });
    return `| ${app} | ${cells.join(' | ')} |`;
  });
  return [`| App | ${systems.join(' | ')} |`, `| --- |${' --- |'.repeat(systems.length)}`, ...rows.filter(Boolean)].join('\n');
}

/** The order of the systems in run `n`: every system takes every place, so none always runs on a warm machine. */
export const order = (systems, n) => systems.map((_, i) => systems[(i + n) % systems.length]);

/** The numbers of a CPU list of the kernel, such as `0-2,12`. */
export const cpuList = (text) => text.trim().split(',').flatMap((part) => {
  const [first, last = first] = part.split('-').map(Number);
  return Array.from({ length: last - first + 1 }, (_, i) => first + i);
});
