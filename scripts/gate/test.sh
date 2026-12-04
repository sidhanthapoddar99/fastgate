#!/usr/bin/env bash
# gate/test.sh — the test rung and the entry point for focused suite runs.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/gate/_gate.sh"

gate_quiet_reexec "$@"
gate_require_file "scripts/test/test.sh" "the test worker"
# The ladder takes this lock before entering its memory lid. A standalone full run
# also takes it, so it waits for the ladder. Focused runs can continue alongside it.
if (( $# == 0 )) || [[ $# == 1 && $1 == all ]]; then
  source "$CTL_ROOT/scripts/gate/_lock.sh"
  gate_lock_take "gate test" "$@"
fi
exec bash "$CTL_ROOT/scripts/test/test.sh" "$@"
