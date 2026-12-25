#!/usr/bin/env bash
# Deploy script of the "next-rs" target: `next-rs build` + `next-rs start`. The contract is the one of
# ../next-start/deploy.sh: cwd is the test app, stdout is only the URL, non-zero exit on failure.
# Env: NEXT_RS_BIN (default: target/debug/next-rs of this repository; run `cargo build` first),
# NEXT_RS_RUNTIME (the runtime of the worker, default: node).
set -euo pipefail
exec 3>&1 1>&2 # everything below goes to stderr; fd 3 is the real stdout for the URL

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
bin="${NEXT_RS_BIN:-$root/target/debug/next-rs}"
: "${NEXT_RS_START_TIMEOUT:=60}"
[[ -x "$bin" ]] || { echo "deploy: $bin is missing. Run: cargo build -p next-rs-cli"; exit 1; }
pnpm install --no-frozen-lockfile --prefer-offline
# Runs the build script of the test app, which ends with `pnpm post-build`.
"$bin" build . 2>&1 | tee .adapter-build-output.log

{
  echo "BUILD_ID: $(node -p 'require("./.next-rs/next-rs-manifest.json").buildId')"
  echo "DEPLOYMENT_ID: next-rs-local"
  echo "NEXT_SUPPORTS_IMMUTABLE_ASSETS: 0"
} > .adapter-build.log

# setsid: the server outlives this script and gets its own process group for cleanup.
# 3>&-: the server must not hold the URL pipe open, or the caller waits for EOF forever.
: > .adapter-server.log # The loop below may read it before the server opens it.
setsid nohup "$bin" start .next-rs --hostname 127.0.0.1 --port 0 --runtime "${NEXT_RS_RUNTIME:-node}" > .adapter-server.log 2>&1 < /dev/null 3>&- &
echo $! > .adapter-server.pid

for ((i = 0; i < NEXT_RS_START_TIMEOUT * 10; i++)); do
  url="$(sed -n 's/^next-rs: ready on //p' .adapter-server.log)"
  if [[ -n "$url" ]]; then
    echo "$url" >&3
    exit 0
  fi
  if ! kill -0 "$(cat .adapter-server.pid)" 2>/dev/null; then
    echo "next-rs start exited before it was ready; .adapter-server.log:" && cat .adapter-server.log
    exit 1
  fi
  sleep 0.1
done
echo "next-rs start was not ready within ${NEXT_RS_START_TIMEOUT}s"
exit 1
