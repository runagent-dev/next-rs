// Which dependencies have known vulnerabilities (SEC-10). Pure: scripts/audit.mjs asks the database
// (https://osv.dev), which has the advisories of RustSec, GitHub and npm. Tests: audit.test.mjs.

const CRATES_IO = 'registry+https://github.com/rust-lang/crates.io-index';
const NPM = 'https://registry.npmjs.org/';

/** The crates of a Cargo.lock. Ours have no source. */
export function cargoPackages(lock) {
  return lock.split('[[package]]').slice(1).flatMap((block) => {
    const value = (key) => new RegExp(`^${key} = "(.*)"$`, 'm').exec(block)?.[1];
    const source = value('source');
    if (!source) return [];
    if (source !== CRATES_IO) throw new Error(`${value('name')} comes from ${source}, which has no advisories`);
    return [{ ecosystem: 'crates.io', name: value('name'), version: value('version') }];
  });
}

/** The packages of a package-lock.json, each version once. */
export function npmPackages(lock) {
  const { lockfileVersion, packages } = JSON.parse(lock);
  if (!packages) throw new Error(`a package-lock.json with lockfileVersion ${lockfileVersion} is not supported`);
  const all = new Map();
  for (const [path, { name = path.split('node_modules/').at(-1), version, link, resolved = NPM }] of Object.entries(packages)) {
    // Without a folder in node_modules it is ours, and a link leads to such a one.
    if (!path.includes('node_modules/') || link) continue;
    if (!resolved.startsWith(NPM)) throw new Error(`${name} comes from ${resolved}, which has no advisories`);
    all.set(`${name}@${version}`, { ecosystem: 'npm', name, version });
  }
  return [...all.values()];
}

/** What RustSec says about a crate without a danger in it. `unsound` is one, and so is a kind that is new to us. */
const HARMLESS = ['unmaintained', 'notice'];
const isDanger = (advisory) => !advisory.withdrawn && !(advisory.affected ?? []).some((a) => HARMLESS.includes(a.database_specific?.informational));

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
    // Dangers first: another one must not hide its twin.
    for (const advisory of advisories.toSorted((a, b) => isDanger(b) - isDanger(a))) {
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
