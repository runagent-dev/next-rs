#!/usr/bin/env bash
# Logs script: the harness needs the BUILD_ID, DEPLOYMENT_ID and NEXT_SUPPORTS_IMMUTABLE_ASSETS
# markers first, then any logs that help debug a failure.
set -euo pipefail
[[ ! -f .adapter-build.log ]] || cat .adapter-build.log
[[ ! -f .adapter-build-output.log ]] || { echo "=== build output ==="; cat .adapter-build-output.log; }
[[ ! -f .adapter-server.log ]] || { echo "=== .adapter-server.log ==="; cat .adapter-server.log; }
