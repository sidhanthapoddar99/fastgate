#!/usr/bin/env bash
# release/gate-part.sh — one part of the release's full gate, on the commit RELEASE_SHA names. The
# release workflow splits the ladder over several machines that start beside the builds, so the gate
# no longer runs after them on one machine, and a test tag runs it as a version tag does.
#
#   bash scripts/release/gate-part.sh <rung>…                           the named static rungs, in full
#   bash scripts/release/gate-part.sh test (--only <f> | --skip <f>)…   one shard of the test rung
#
# Every part runs through ctl on the whole repository, never through a cache or a receipt, because a
# checkout on CI has no earlier run to trust. The gate gets only its runtime settings, so no token a
# step may hold reaches the code under test, and a fastgate home of its own in a new folder, because
# a test build refuses the account's own home. A rung that could not run exits 3, which fails the job.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/worktree/_git.sh"

usage="usage: gate-part.sh <lint|typecheck|check>… | gate-part.sh test (--only <filter> | --skip <filter>)…"
(( $# )) || die "$usage"
[[ -n ${RELEASE_SHA:-} ]] || die "RELEASE_SHA is not set; the workflow gives it the commit the plan picked"
[[ $RELEASE_SHA =~ ^[0-9a-f]{40}$ ]] || die "RELEASE_SHA is not a full commit: $RELEASE_SHA"

require_checkout() {
  local dirty
  [[ $(wt_commit "$CTL_ROOT" HEAD) == "$RELEASE_SHA" ]] || die "check out RELEASE_SHA before the gate"
  dirty=$(wt_dirty "$CTL_ROOT") || die "cannot verify the gate's checkout"
  [[ -z $dirty ]] || die "the gate's checkout has uncommitted changes: $dirty"
}

scratch=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fastgate-gate.XXXXXX") || die "could not make the gate's home folder"
trap 'rm -rf -- "$scratch"' EXIT

# gate <ctl gate args…> — ctl gate with nothing from the job's environment but what a run needs
gate() {
  env -i "PATH=$PATH" "HOME=$HOME" "CI=${CI:-}" "XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-}" \
    "DBUS_SESSION_BUS_ADDRESS=${DBUS_SESSION_BUS_ADDRESS:-}" "FASTGATE_HOME=$scratch/home" \
    WORKTREE_ONLY=0 ./ctl gate "$@"
}

require_checkout
if [[ $1 == test ]]; then
  (( $# >= 3 )) || die "$usage"
  gate test "${@:2}"
else
  for rung; do
    case $rung in lint|typecheck|check) ;; *) die "$rung is not a static rung; $usage" ;; esac
  done
  for rung; do section "gate $rung (release, in full)"; gate "$rung"; done
fi
# A part that wrote into its tree is caught here.
require_checkout
