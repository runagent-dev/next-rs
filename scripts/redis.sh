#!/usr/bin/env bash
# The Redis of the cache tests (CAC-4, CAC-8), built from its source. Only tests use it.
# usage: scripts/redis.sh install   build the pinned version into compat/redis/<version> (about a minute)
#        scripts/redis.sh path      print the path of redis-server; fails when it is not installed
#        scripts/redis.sh help      this text
set -euo pipefail
case "${1:-}" in help | -h | --help | "") sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//'; [[ -n ${1:-} ]]; exit ;; esac
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
# The hash is from https://github.com/redis/redis-hashes.
version=8.12.2
sha256=4e8d8d5d9922eff2357a1c091bf1dc88438c3cded5dd1a826b38d0a8dd667c00
folder="$root/compat/redis/$version"

case "$1" in
  install)
    [[ ! -x "$folder/redis-server" ]] || { echo "redis.sh: $version is installed"; exit 0; }
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    curl -fsSL --retry 3 -o "$work/redis.tar.gz" "https://download.redis.io/releases/redis-$version.tar.gz"
    echo "$sha256  $work/redis.tar.gz" | sha256sum --check --quiet
    mkdir "$work/source"
    tar -xzf "$work/redis.tar.gz" -C "$work/source" --strip-components=1
    jobs="$(nproc)"
    if ! nice make -C "$work/source" -j"$((jobs < 8 ? jobs : 8))" MALLOC=libc redis-server > "$work/log" 2>&1; then
      tail -30 "$work/log" >&2
      exit 1
    fi
    mkdir -p "$folder"
    # The last step, so that a build that stops halfway leaves nothing that looks complete.
    cp "$work/source/src/redis-server" "$folder/new"
    mv "$folder/new" "$folder/redis-server"
    echo "redis.sh: installed $version"
    ;;
  path)
    [[ -x "$folder/redis-server" ]] || { echo "redis.sh: not installed. Run: scripts/redis.sh install" >&2; exit 2; }
    echo "$folder/redis-server"
    ;;
  *) echo "redis.sh: unknown command $1" >&2; exit 2 ;;
esac
