// What a server process and its children use, from /proc.
import { readFileSync, readdirSync } from 'node:fs';

/** The server process and everything that it started. */
export function family(pid) {
  const parents = new Map();
  for (const name of readdirSync('/proc').filter((n) => /^\d+$/.test(n))) {
    try {
      const parent = Number(readFileSync(`/proc/${name}/stat`, 'utf8').replace(/^.*\) /, '').split(' ')[1]);
      parents.set(Number(name), parent);
    } catch {} // It ended meanwhile.
  }
  const all = [pid];
  for (const one of all) for (const [child, parent] of parents) if (parent === one) all.push(child);
  return all;
}

/** Memory in MiB: the proportional set size of all of them. */
export const pss = (pid) => family(pid).reduce((sum, p) => sum + Number(/^Pss:\s+(\d+)/m.exec(readFileSync(`/proc/${p}/smaps_rollup`, 'utf8'))[1]) / 1024, 0);
/** CPU time in milliseconds. The kernel counts it in ticks of 10 ms. */
export const cpu = (pid) => family(pid).reduce((sum, p) => {
  const fields = readFileSync(`/proc/${p}/stat`, 'utf8').replace(/^.*\) /, '').split(' ');
  return sum + (Number(fields[11]) + Number(fields[12])) * 10;
}, 0);
