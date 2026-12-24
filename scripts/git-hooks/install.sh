#!/usr/bin/env bash
# Installs the repo's git hooks into the shared git dir (main checkout and all worktrees).
# usage: scripts/git-hooks/install.sh
#   pre-commit  rustfmt check (fast)
#   commit-msg  TDD rules: production code needs a test change and a requirement ID
#   pre-push    scripts/verify.sh
set -euo pipefail
case "${1:-}" in help | -h | --help) sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;; esac
dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
hooks="$(git rev-parse --git-common-dir)/hooks"
mkdir -p "$hooks"
for hook in pre-commit commit-msg pre-push; do
  install -m 755 "$dir/$hook" "$hooks/$hook"
done
echo "installed pre-commit, commit-msg and pre-push into $hooks"
