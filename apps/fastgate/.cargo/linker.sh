#!/usr/bin/env bash
# Use the system C driver for startup objects and library paths.
set -euo pipefail

args=()
for arg; do
  case "$arg" in
    # The workspace's shipped profile asks rustc to strip debug info.
    -Wl,--strip-debug) exec cc "$@" ;;
    -fuse-ld=lld) ;;
    *) args+=("$arg") ;;
  esac
done

wild=$(command -v wild) || {
  printf '%s\n' 'Wild is missing. Run ./ctl setup to install the pinned linker.' >&2
  exit 127
}

# -B works with C drivers that predate -fuse-ld=wild.
search=$(mktemp -d "${TMPDIR:-/tmp}/fastgate-link.XXXXXXXX")
trap 'rm -rf -- "$search"' EXIT
ln -s -- "$wild" "$search/ld"
# Replace the output without modifying an inode Cargo may have linked elsewhere.
cc "-B$search/" -Wl,--no-update-in-place "${args[@]}"
