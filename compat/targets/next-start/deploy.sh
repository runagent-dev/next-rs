#!/usr/bin/env bash
# Deploy script of the "next-start" target: plain `next build` + `next start`, the baseline that
# next-rs is measured against (docs/prd.md "Run the official suite against plain next start first").
# The Next.js harness runs it with cwd = the isolated test app. Contract
# (docs/01-app/03-api-reference/07-adapters/04-testing-adapters.mdx at v16.5.3):
# print only the URL on stdout, diagnostics on stderr, non-zero exit on failure.
set -euo pipefail
exec 3>&1 1>&2 # everything below goes to stderr; fd 3 is the real stdout for the URL

: "${NEXT_RS_START_TIMEOUT:=60}"
pnpm install --no-frozen-lockfile --prefer-offline
# The test app's build script is `next build && pnpm post-build`.
pnpm build 2>&1 | tee .adapter-build-output.log

{
  echo "BUILD_ID: $(cat .next/BUILD_ID 2>/dev/null || cat "${NEXT_DIST_DIR:-.next}/BUILD_ID")"
  echo "DEPLOYMENT_ID: next-start-local"
  echo "NEXT_SUPPORTS_IMMUTABLE_ASSETS: 0"
} > .adapter-build.log

# A free port from the kernel.
port="$(node -e 'const s=require("net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')"
# setsid: the server outlives this script and gets its own process group for cleanup.
# 3>&-: the server must not hold the URL pipe open, or the caller waits for EOF forever.
setsid nohup pnpm next start --hostname 127.0.0.1 --port "$port" > .adapter-server.log 2>&1 < /dev/null 3>&- &
echo $! > .adapter-server.pid

url="http://127.0.0.1:$port"
for ((i = 0; i < NEXT_RS_START_TIMEOUT * 10; i++)); do
  if curl -s -o /dev/null --max-time 2 "$url/"; then
    echo "$url" >&3
    exit 0
  fi
  if ! kill -0 "$(cat .adapter-server.pid)" 2>/dev/null; then
    echo "next start exited before it answered; .adapter-server.log:" && cat .adapter-server.log
    exit 1
  fi
  sleep 0.1
done
echo "next start did not answer on $url within ${NEXT_RS_START_TIMEOUT}s"
exit 1
