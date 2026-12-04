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

missing_wild() {
  printf '%s\n' 'Wild is missing. Run ./ctl setup to install the pinned linker.' >&2
  exit 127
}
wild=$(type -P wild) || missing_wild
wild=$(readlink -f -- "$wild") || missing_wild
# A mise shim dispatches by its invocation name. Resolve Wild before the C driver calls it as ld.
if [[ ${wild##*/} == mise ]]; then
  mise=$wild
  driver=$(readlink -f -- "${BASH_SOURCE[0]}") || missing_wild
  wild=$("$mise" --cd "${driver%/*}/../../.." which wild) || missing_wild
  [[ $wild == /* && -f $wild && -x $wild && ! $wild -ef $mise ]] || missing_wild
fi

# -B works with C drivers that predate -fuse-ld=wild.
search=$(mktemp -d "${TMPDIR:-/tmp}/fastgate-link.XXXXXXXX")
trap 'rm -rf -- "$search"' EXIT
ln -s -- "$wild" "$search/ld"
# Replace the output without modifying an inode Cargo may have linked elsewhere.
cc "-B$search/" -Wl,--no-update-in-place "${args[@]}"
