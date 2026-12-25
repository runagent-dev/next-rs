#!/usr/bin/env bash
# The official Next.js deployment suite (testing layer 2), at the pin in compat/upstream.json.
# usage: scripts/suite.sh setup                      check out the pinned Next.js, install, build, get Chromium
#        scripts/suite.sh run <target> [options] [test files...]
#            --concurrency N   suites at a time (default 2)
#            --retries N       tries again for a failing suite (default 2, the default of Next.js)
#            --group I/N       run the I-th of N equal groups (sharding)
#            test files        e.g. test/e2e/app-dir/rsc-basic/rsc-basic.test.ts; none = the whole suite
#        scripts/suite.sh help                       this text
# Targets: compat/targets/<target>/{deploy,logs,cleanup}.sh. "next-start" is plain `next start`,
# the baseline. A run writes target/suite/<target>/<time>/ (run.log, raw/, tests.json, summary.json)
# and checks it against the protected set (scripts/protected.mjs). Last line: DONE or FAIL.
# Env: NEXT_RS_NEXTJS_DIR (default ~/.cache/next-rs/nextjs), NEXT_E2E_TEST_TIMEOUT (default 240000).
# Chromium's system libraries: with sudo, `pnpm playwright install-deps chromium` in the checkout;
# without it, setup extracts the missing ones from .deb files into ~/.cache/next-rs/syslibs.
set -euo pipefail
case "${1:-}" in help | -h | --help | "") sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; [[ -n ${1:-} ]]; exit ;; esac
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
nextjs="${NEXT_RS_NEXTJS_DIR:-$HOME/.cache/next-rs/nextjs}"
syslibs="$HOME/.cache/next-rs/syslibs"
pin() { node -p "require('$root/compat/upstream.json').next.$1"; }
trap 'rc=$?; [[ $rc == 0 ]] || echo "suite: FAIL (rc=$rc)"' EXIT

check_pin() {
  local head
  head="$(git -C "$nextjs" rev-parse HEAD 2>/dev/null || true)"
  if [[ "$head" != "$(pin commit)" ]]; then
    echo "suite: $nextjs is at '${head:-nothing}', not the pin $(pin tag) ($(pin commit)). Run: scripts/suite.sh setup" >&2
    exit 2
  fi
}

case "$1" in
  setup)
    if [[ ! -d "$nextjs/.git" ]]; then
      mkdir -p "$(dirname "$nextjs")"
      git clone --filter=blob:none --depth 1 --branch "$(pin tag)" "https://github.com/$(pin repo)" "$nextjs"
    fi
    check_pin
    (
      cd "$nextjs"
      pnpm install --frozen-lockfile
      pnpm build
      pnpm install --frozen-lockfile
      pnpm playwright install chromium
    )
    # Libraries that Chromium needs and this machine lacks, without root: apt-get download +
    # dpkg -x. Package names are those of Ubuntu 24.04 (the dev machine and CI image).
    shell="$(cd "$nextjs" && node -p "require('playwright-chromium').chromium.executablePath()")"
    if ldd "$shell" | grep -q 'not found'; then
      echo "suite: Chromium lacks system libraries; extracting them into $syslibs"
      mkdir -p "$syslibs/debs"
      (cd "$syslibs/debs" && apt-get download libnss3 libnspr4 libasound2t64 libgbm1)
      for deb in "$syslibs"/debs/*.deb; do dpkg -x "$deb" "$syslibs/root"; done
      if LD_LIBRARY_PATH="$syslibs/root/usr/lib/x86_64-linux-gnu" ldd "$shell" | grep 'not found'; then
        echo "suite: still missing the libraries above. Install them: (cd $nextjs && sudo pnpm playwright install-deps chromium)" >&2
        exit 1
      fi
    fi
    git -C "$nextjs" rev-parse HEAD > "$nextjs/.next-rs-ready"
    echo "suite: setup DONE"
    ;;
  run)
    shift
    target="${1:-}"
    shift || true
    scripts_dir="$root/compat/targets/$target"
    [[ -n "$target" && -x "$scripts_dir/deploy.sh" ]] || { echo "suite: no target '$target' (compat/targets/<target>/deploy.sh)" >&2; exit 2; }
    check_pin
    [[ "$(cat "$nextjs/.next-rs-ready" 2>/dev/null)" == "$(pin commit)" ]] || { echo "suite: the checkout is not built. Run: scripts/suite.sh setup" >&2; exit 2; }
    concurrency=2
    retries=2
    group=()
    files=()
    while (($#)); do
      case "$1" in
        --concurrency) concurrency="$2"; shift 2 ;;
        --retries) retries="$2"; shift 2 ;;
        --group) group=(-g "$2"); shift 2 ;;
        *) files+=("$1"); shift ;;
      esac
    done
    run_dir="$root/target/suite/$target/$(date -u +%Y%m%dT%H%M%SZ)"
    mkdir -p "$run_dir/raw"
    # run-tests.js writes <test file>.results.json next to each test file.
    find "$nextjs/test" -name '*.results.json' -not -path '*/node_modules/*' -delete
    {
      echo "target: $target"
      echo "nextjs: $(pin tag) $(pin commit)"
      echo "next-rs: $(git -C "$root" rev-parse HEAD)$(git -C "$root" diff --quiet || echo ' (dirty)')"
      echo "node: $(node -v)"
      echo "host: $(uname -srm), $(nproc) cpus"
      [[ ! -d "$syslibs/root" ]] || echo "chromium libs: $syslibs (extracted .debs, no system fonts)"
      echo "args: --concurrency $concurrency --retries $retries ${group[*]} ${files[*]}"
    } > "$run_dir/meta.txt"
    echo "suite: run dir $run_dir"
    rc=0
    (
      cd "$nextjs"
      lib="$syslibs/root/usr/lib/x86_64-linux-gnu"
      [[ ! -d "$lib" ]] || export LD_LIBRARY_PATH="$lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
      env PATH="$root/scripts/suite-bin:$PATH" NEXT_TEST_MODE=deploy \
        NEXT_E2E_TEST_TIMEOUT="${NEXT_E2E_TEST_TIMEOUT:-240000}" \
        NEXT_EXTERNAL_TESTS_FILTERS=test/deploy-tests-manifest.json \
        IS_TURBOPACK_TEST=1 \
        NEXT_TEST_JOB=1 \
        NEXT_TELEMETRY_DISABLED=1 \
        NEXT_TEST_SKIP_RESULT_CACHE=1 \
        NEXT_TEST_DEPLOY_SCRIPT_PATH="$scripts_dir/deploy.sh" \
        NEXT_TEST_DEPLOY_LOGS_SCRIPT_PATH="$scripts_dir/logs.sh" \
        NEXT_TEST_CLEANUP_SCRIPT_PATH="$scripts_dir/cleanup.sh" \
        node run-tests.js -c "$concurrency" --retries "$retries" "${group[@]}" --type e2e "${files[@]}"
    ) 2>&1 | tee "$run_dir/run.log" || rc=$?
    while IFS= read -r -d '' f; do
      rel="${f#"$nextjs"/}"
      mv "$f" "$run_dir/raw/${rel//\//__}"
    done < <(find "$nextjs/test" -name '*.results.json' -not -path '*/node_modules/*' -print0)
    node "$root/scripts/protected.mjs" ingest "$run_dir" "$nextjs"
    partial=()
    ((${#files[@]} == 0 && ${#group[@]} == 0)) || partial=(--partial)
    node "$root/scripts/protected.mjs" check "$target" "$run_dir" "${partial[@]}"
    # Failing upstream tests are expected (that is what the baseline records); only a lost
    # protected test fails the run. rc of run-tests.js is kept in meta.txt.
    echo "run-tests.js rc: $rc" >> "$run_dir/meta.txt"
    echo "suite: DONE"
    ;;
  *) echo "suite: unknown command '$1' (try help)" >&2; exit 2 ;;
esac
