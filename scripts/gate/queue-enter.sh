#!/usr/bin/env bash
# This is the first process the pinned queue starts. The heavy payload has a separate start cut.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-scope.sh"
source "$CTL_ROOT/scripts/gate/_queue-fd.sh"

session=$1 worktree=$2 memory=$3 width=$4 build=$5 tests=$6
shift 6
scope_mode=exact minimum_width=1
if [[ ${1:-} == estimated ]]; then scope_mode=estimated; shift; fi
if [[ ${1:-} == exact-threads ]]; then minimum_width=$width; shift; fi
[[ -d $session && ! -L $session && -O $session ]] ||
  fg_queue_unavailable "the queued worker has no owned registration"
refuse() {
  : > "$session/scope-refused"
  fg_queue_unavailable "$1"
}
[[ ${1:-} == -- ]] || refuse "no inner command"
shift
[[ $# -gt 0 && $(pwd -P) == "$worktree" ]] ||
  refuse "the queued worker is not in its registered checkout"
if ! scope=$(fg_queue_scope "${session##*/}" "$memory" "$width" "$scope_mode" "$minimum_width"); then
  refuse "the pinned binary did not place the worker in its exact capped, no-swap scope"
fi
if [[ $scope_mode == estimated ]]; then
  export TEST_MEMORY="$(( FASTGATE_LEASE_MEMORY / 1048576 ))M"
fi
(( build <= FASTGATE_LEASE_THREADS )) || build=$FASTGATE_LEASE_THREADS
(( tests <= FASTGATE_LEASE_THREADS )) || tests=$FASTGATE_LEASE_THREADS
printf '%s\n%s\n%s\n' "$scope" "$build" "$tests" > "$session/scope"
printf '%s\n' "$worktree" > "$session/checkout"
export FG_CTL_QUEUE_SESSION="$session"
export CARGO_BUILD_JOBS="$build" RUST_TEST_THREADS="$tests"
export NEXTEST_TEST_THREADS="$tests" CMAKE_BUILD_PARALLEL_LEVEL="$build" CTEST_PARALLEL_LEVEL="$tests"
unset -v FG_CTL_FENCE_COPIES
fence_receipt="$session/fence-copies"
if [[ -f $fence_receipt && ! -L $fence_receipt && -O $fence_receipt ]] &&
    [[ $(stat -Lc %s -- "$fence_receipt") -le 512 ]]; then
  fg_queue_close_fence_copies "$(< "$fence_receipt")" || :
fi
: > "$session/payload-start"
exec "$@"
