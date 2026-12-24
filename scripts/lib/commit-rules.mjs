// The TDD rules of a commit (PRD "Instructions for the coding agent", rule 2: a failing test
// first, and the requirement ID in the test and the commit). Pure: scripts/git-hooks/commit-msg
// passes the staged files and the message. Tests: scripts/lib/commit-rules.test.mjs.
//
// A commit that changes production code must:
// 1. change a test too, or say why not with a trailer `No-Test: <reason>`;
// 2. name a PRD requirement ID in its message (`CMP-1`), or say why not with a trailer
//    `No-Requirement: <reason>`.
// Commits that change only tests, fixtures, docs, scripts or CI pass without either.

/** Production code: Rust sources of a crate and sources of a JS package. Not tests. */
export function isProductionFile(path) {
  if (/^crates\/[^/]+\/src\/.+\.rs$/.test(path)) return true;
  if (/^packages\/[^/]+\/src\/.+\.(?:[cm]?[jt]sx?)$/.test(path)) return !isTestFile(path, '');
  return false;
}

/**
 * A test change: a file under a tests/ or fixtures/ folder, a *.test.* file, or a Rust source
 * whose staged diff adds a #[test] or #[cfg(test)] line.
 */
export function isTestFile(path, addedLines) {
  if (/(^|\/)(tests|fixtures)\//.test(path)) return true;
  if (/\.test\.[cm]?[jt]sx?$/.test(path)) return true;
  if (path.endsWith('.rs') && /^\s*#\[(test|cfg\(test\)|tokio::test)/m.test(addedLines ?? '')) return true;
  return false;
}

function trailer(message, key) {
  const m = message.match(new RegExp(`^${key}:[ \\t]*(\\S.*)$`, 'mi'));
  return m ? m[1].trim() : undefined;
}

/**
 * @param {{ files: {path: string, added: string}[], message: string, ids: Set<string> }} commit
 *   files: staged paths with the lines that the staged diff adds; ids: the PRD requirement IDs.
 * @returns {string[]} the broken rules, empty when the commit is fine.
 */
export function checkCommit({ files, message, ids }) {
  const production = files.filter((f) => isProductionFile(f.path));
  if (production.length === 0) return [];
  const errors = [];
  const body = message
    .split('\n')
    .filter((l) => !l.startsWith('#'))
    .join('\n');

  const hasTest = files.some((f) => isTestFile(f.path, f.added));
  if (!hasTest && !trailer(body, 'No-Test')) {
    errors.push(
      `production code changed (${production.map((f) => f.path).join(', ')}) without a test change. ` +
        'Write the failing test first and commit it with the code, or add a trailer "No-Test: <reason>".',
    );
  }

  const named = [...body.matchAll(/\b([A-Z]{2,5}-\d+)\b/g)].map((m) => m[1]).filter((id) => ids.has(id));
  if (named.length === 0 && !trailer(body, 'No-Requirement')) {
    errors.push(
      'the message names no PRD requirement (for example "CMP-1"). ' +
        'Name the requirement this change serves, or add a trailer "No-Requirement: <reason>".',
    );
  }
  return errors;
}
