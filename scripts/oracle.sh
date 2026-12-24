#!/usr/bin/env bash
# Golden files from the pinned Next.js oracle (compat/oracle, versions in compat/upstream.json).
# usage: scripts/oracle.sh install   install the oracle's pinned npm packages (npm ci)
#        scripts/oracle.sh regen     write every golden file again from the oracle
#        scripts/oracle.sh check     fail if any golden differs from what the oracle prints now
#        scripts/oracle.sh help      this text
# Goldens: fixtures/routes/<case>/expected.routes.json. Never edit one by hand: change the fixture,
# then regen, and commit both. Rust tests read the goldens, so `cargo test` needs no Node.
set -euo pipefail
case "${1:-}" in help | -h | --help | "") sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'; [[ -n ${1:-} ]]; exit ;; esac
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
oracle="$root/compat/oracle"

need_oracle() {
  if [[ ! -d "$oracle/node_modules/next" ]]; then
    echo "oracle.sh: the oracle is not installed. Run: scripts/oracle.sh install" >&2
    exit 2
  fi
  local want have
  want="$(node -p "require('$root/compat/upstream.json').next.npm")"
  have="$(node -p "require('$oracle/node_modules/next/package.json').version")"
  if [[ "$want" != "$have" ]]; then
    echo "oracle.sh: installed next@$have, but compat/upstream.json pins $want. Run: scripts/oracle.sh install" >&2
    exit 2
  fi
}

case "$1" in
  install) (cd "$oracle" && npm ci --no-audit --no-fund) ;;
  regen | check)
    need_oracle
    fail=0
    for dir in "$root"/fixtures/routes/*/; do
      golden="${dir}expected.routes.json"
      actual="$(node "$oracle/discover-routes.mjs" "$dir")"
      if [[ "$1" == regen ]]; then
        printf '%s\n' "$actual" > "$golden"
        echo "wrote ${golden#"$root"/}"
      elif ! diff -u --label "${golden#"$root"/} (committed)" --label "oracle" "$golden" <(printf '%s\n' "$actual"); then
        fail=1
      fi
    done
    if ((fail)); then
      echo "oracle.sh: goldens differ from the oracle. If the fixture changed on purpose, run scripts/oracle.sh regen." >&2
      exit 1
    fi
    [[ "$1" == regen ]] || echo "oracle.sh: all goldens match next@$(node -p "require('$oracle/node_modules/next/package.json').version")"
    ;;
  *) echo "oracle.sh: unknown command '$1' (try help)" >&2; exit 2 ;;
esac
