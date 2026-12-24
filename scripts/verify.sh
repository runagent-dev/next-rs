#!/usr/bin/env bash
# The one gate. Local runs, the pre-push hook and CI all run exactly this.
# usage: scripts/verify.sh          every check below; stops at a failure
#        scripts/verify.sh help     this text
# Checks: rustfmt, clippy (-D warnings, pedantic), cargo test, the script tests (node:test),
# requirement IDs in test names (scripts/reqs.mjs check) and the oracle goldens
# (scripts/oracle.sh check). The goldens need the oracle installed (scripts/setup.sh); without it
# the step is skipped with a warning, except under CI=true, where it fails.
# The last line is "verify: DONE" or "verify: FAIL <step>", so a monitor can grep for those words.
set -euo pipefail
case "${1:-}" in help | -h | --help) sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;; esac
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
export PATH="$HOME/.cargo/bin:$PATH"

step=""
trap 'rc=$?; [[ $rc == 0 ]] || echo "verify: FAIL ${step:-setup} (rc=$rc)"' EXIT
run() {
  step="$1"
  shift
  echo "== $step"
  "$@"
}

run fmt cargo fmt --all -- --check
run clippy cargo clippy --workspace --all-targets --locked -- -D warnings
run cargo-test cargo test --workspace --locked
# The rest needs only the binaries that cargo test built, so it runs at the same time. The output of
# each check appears whole, in this order.
logs="$(mktemp -d)"
names=()
pids=()
start() {
  names+=("$1")
  "${@:2}" > "$logs/$1" 2>&1 &
  pids+=($!)
}
start script-tests node --test 'scripts/**/*.test.mjs' 'compat/targets/*.test.mjs' 'packages/**/*.test.mjs' 'compat/server/*.test.mjs' 'bench/**/*.test.mjs'
start reqs node scripts/reqs.mjs check
if [[ -d compat/oracle/node_modules/next ]]; then
  start oracle scripts/oracle.sh check
elif [[ "${CI:-}" == true ]]; then
  step=oracle
  echo "verify: the oracle is not installed (CI requires it). Run scripts/oracle.sh install." >&2
  exit 1
else
  echo "== oracle: SKIPPED, not installed. Run scripts/setup.sh to check goldens locally." >&2
fi
failed=""
for i in "${!names[@]}"; do
  rc=0
  wait "${pids[$i]}" || rc=$?
  echo "== ${names[$i]}"
  cat "$logs/${names[$i]}"
  [[ $rc == 0 ]] || failed+=" ${names[$i]}"
done
rm -rf "$logs"
if [[ -n "$failed" ]]; then
  step="${failed# }"
  exit 1
fi
step=""
echo "verify: DONE"
