#!/usr/bin/env bash
# Golden files from the pinned Next.js oracle (compat/oracle, versions in compat/upstream.json).
# usage: scripts/oracle.sh install   install the pinned npm packages of the oracle and of compat/bun (npm ci)
#        scripts/oracle.sh regen     write every golden file again from the oracle
#        scripts/oracle.sh check     fail if any golden differs from what the oracle prints now
#        scripts/oracle.sh help      this text
# Goldens: fixtures/routes/<case>/expected.routes.json (route discovery) and
# fixtures/analyze/<case>/expected.rendering.json (static or dynamic, from a real `next build`),
# fixtures/router/<case>/expected.resolve.json (what @next/routing does with each request)
# fixtures/images/<case>/expected.images.json (the rules of the image optimizer)
# and fixtures/env/<case>/expected.env.json (what Next.js reads from a file with variables).
# Never edit one by hand: change the fixture, then regen, and commit both. Rust tests read the
# goldens, so `cargo test` needs no Node. The oracle runs on all fixtures at the same time.
set -euo pipefail
case "${1:-}" in help | -h | --help | "") sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; [[ -n ${1:-} ]]; exit ;; esac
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
  install) for dir in "$oracle" "$root/compat/bun"; do (cd "$dir" && npm ci --no-audit --no-fund); done ;;
  regen | check)
    need_oracle
    fail=0
    out="$(mktemp -d)"
    trap 'rm -rf "$out"' EXIT
    goldens=()
    pids=()
    # start <golden> <oracle script>: runs the oracle on the golden's directory in the background.
    start() {
      local n=${#goldens[@]}
      node "$oracle/$2" "$(dirname "$1")" > "$out/$n" 2> "$out/$n.err" &
      goldens+=("$1")
      pids+=($!)
    }
    for dir in "$root"/fixtures/routes/*/; do start "${dir}expected.routes.json" discover-routes.mjs; done
    for dir in "$root"/fixtures/analyze/*/; do start "${dir}expected.rendering.json" build-rendering.mjs; done
    for dir in "$root"/fixtures/router/*/; do start "${dir}expected.resolve.json" resolve-routes.mjs; done
    for dir in "$root"/fixtures/images/*/; do start "${dir}expected.images.json" image-rules.mjs; done
    for dir in "$root"/fixtures/env/*/; do start "${dir}expected.env.json" read-env.mjs; done
    for n in "${!goldens[@]}"; do
      golden="${goldens[$n]}"
      if ! wait "${pids[$n]}"; then
        echo "oracle.sh: the oracle failed on ${golden#"$root"/}:" >&2
        cat "$out/$n.err" >&2
        fail=1
      elif [[ "$1" == regen ]]; then
        cp "$out/$n" "$golden"
        echo "wrote ${golden#"$root"/}"
      elif ! diff -u --label "${golden#"$root"/} (committed)" --label "oracle" "$golden" "$out/$n"; then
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
