// Which dependencies have known vulnerabilities (SEC-10). Pure: scripts/audit.mjs asks the database
// (https://osv.dev), which has the advisories of RustSec, GitHub and npm. Tests: audit.test.mjs.

/** The crates of a Cargo.lock that come from crates.io. Ours have no source. */
export function cargoPackages(lock) {
  return lock.split('[[package]]').slice(1).flatMap((block) => {
    const value = (key) => new RegExp(`^${key} = "(.*)"$`, 'm').exec(block)?.[1];
    if (!value('source')?.startsWith('registry+')) return [];
    return [{ ecosystem: 'crates.io', name: value('name'), version: value('version') }];
  });
}

/** Whether an advisory is about a danger. RustSec also says there which crates nobody maintains. */
const isDanger = (advisory) => !advisory.withdrawn && !(advisory.affected ?? []).some((a) => a.database_specific?.informational);

/**
 * @param {{ name: string, version: string, advisories: object[] }[]} packages with what OSV knows of each.
 * @param {{ id: string, reason: string }[]} exceptions the reviewed ones, by any ID of the advisory.
 * @returns {{ problems: string[], notes: string[] }} what fails the build, and what only deserves a look.
 */
export function judge(packages, exceptions) {
  const [problems, notes, used] = [[], [], new Set()];
  for (const { name, version, advisories } of packages) {
    // The same advisory can come from RustSec and from GitHub.
    const seen = new Set();
    for (const advisory of advisories) {
      const ids = [advisory.id, ...(advisory.aliases ?? [])];
      const text = `${name} ${version}: ${advisory.id} ${advisory.summary ?? ''}`.trim();
      const reviewed = exceptions.find((e) => ids.includes(e.id));
      if (reviewed) used.add(reviewed);
      if (ids.some((id) => seen.has(id))) continue;
      for (const id of ids) seen.add(id);
      if (reviewed) notes.push(`${text} (reviewed: ${reviewed.reason})`);
      else (isDanger(advisory) ? problems : notes).push(text);
    }
  }
  for (const e of exceptions) {
    if (!e.reason) problems.push(`the exception for ${e.id} has no reason`);
    if (!used.has(e)) problems.push(`the exception for ${e.id} is not needed any more`);
  }
  return { problems, notes };
}
