// Pure functions for bench/many.mjs, which does the I/O.
import { median, percentile } from './stats.mjs';

/** The names of the apps: `copies` of each, those of one kind apart, as `blog-2`. */
export const names = (kinds, copies) => Array.from({ length: copies }, (_, i) => kinds.map((kind) => `${kind}-${i + 1}`)).flat();

const range = (values, digits) => `${median(values).toFixed(digits)} (${Math.min(...values).toFixed(digits)}–${Math.max(...values).toFixed(digits)})`;

/** Whether each measure is within its limit in docs/prd.md, from the raw results of all runs. */
export function verdict(results) {
  const of = (system, measure) => results.filter((r) => r.system === system).map((r) => r[measure]).filter((v) => v !== undefined);
  const [base, ours] = [of('next start', 'active'), of('next-rs', 'active')];
  // The kindest number for `next start`: none of its idle apps ever had a request.
  const fresh = of('next start', 'activeFresh');
  const share = (part, whole) => (median(part) / median(whole)) * 100;
  const wakes = of('next-rs', 'wakes').flat();
  const host = of('next-rs', 'asleep');
  const rows = [
    ['PERF-1', 'Memory with 2 active apps, as a share of `next start`', share(ours, base), 50, 25, '%', `${range(ours, 0)} MiB against ${range(base, 0)} MiB`],
    ['PERF-1', 'The same, when the idle apps of `next start` never had a request', share(ours, fresh), 50, 25, '%', `against ${range(fresh, 0)} MiB`],
    ['PERF-2', 'Memory of the server while all apps sleep', median(host), 150, 80, ' MiB', `${range(host, 1)} MiB`],
    ['PERF-7', 'p95 time to the first byte of a request that wakes an app', percentile(wakes, 95), 1500, 500, ' ms', `median ${median(wakes).toFixed(0)}, highest ${Math.max(...wakes).toFixed(0)} ms, ${wakes.length} wakes`],
  ];
  return rows.map(([id, what, value, required, goal, unit, detail]) => ({ id, what, value, required, goal, unit, detail, result: value <= goal ? 'goal met' : value <= required ? 'met' : 'missed' }));
}

export const toTable = (rows) => [
  '| | Measure | Measured | Required | Goal | |',
  '| --- | --- | --- | --- | --- | --- |',
  ...rows.map((r) => `| ${r.id} | ${r.what} | ${r.value.toFixed(0)}${r.unit} (${r.detail}) | ≤ ${r.required}${r.unit} | ≤ ${r.goal}${r.unit} | ${r.result} |`),
].join('\n');
