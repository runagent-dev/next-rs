#!/usr/bin/env bash
# Deploy script of the "next-rs-bun" target: the "next-rs" target with the worker on the pinned Bun
# (`npm ci --prefix compat/bun` first). The build still runs on Node.
set -euo pipefail
here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
export NEXT_RS_RUNTIME="$here/../../bun/node_modules/.bin/bun"
"$NEXT_RS_RUNTIME" --version >&2
exec "$here/../next-rs/deploy.sh"
