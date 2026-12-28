#!/usr/bin/env bash
# Sets up a dev machine for next-rs. Safe to run again.
# usage: scripts/setup.sh         check the toolchains, install the oracle, the Redis of the tests and the git hooks
#        scripts/setup.sh help    this text
# Needs: rustup (https://rustup.rs), a C toolchain (Ubuntu: build-essential), Node >= 22, npm.
set -euo pipefail
case "${1:-}" in help | -h | --help) sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;; esac
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
export PATH="$HOME/.cargo/bin:$PATH"

missing=0
need() { command -v "$1" >/dev/null || { echo "setup: missing $1. $2" >&2; missing=1; }; }
need rustup "Install it from https://rustup.rs"
need cc "Install a C toolchain (Ubuntu: sudo apt-get install build-essential)"
need node "Install Node 22 or later"
need npm "It comes with Node"
((missing == 0)) || exit 1
node -e 'process.exit(Number(process.versions.node.split(".")[0]) >= 22 ? 0 : 1)' ||
  { echo "setup: Node $(node -v) is too old; next-rs needs 22 or later." >&2; exit 1; }

# rust-toolchain.toml names the toolchain; this installs it when it is missing.
rustup show active-toolchain >/dev/null
scripts/oracle.sh install
scripts/redis.sh install
scripts/git-hooks/install.sh
echo "setup: done. Run scripts/verify.sh before you push."
