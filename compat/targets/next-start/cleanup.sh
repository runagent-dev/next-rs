#!/usr/bin/env bash
# Cleanup script: stops the server process group that deploy.sh started.
set -euo pipefail
[[ -f .adapter-server.pid ]] || exit 0
pid="$(cat .adapter-server.pid)"
kill -TERM -- "-$pid" 2>/dev/null || true
for _ in $(seq 50); do kill -0 "$pid" 2>/dev/null || exit 0; sleep 0.1; done
kill -KILL -- "-$pid" 2>/dev/null || true
