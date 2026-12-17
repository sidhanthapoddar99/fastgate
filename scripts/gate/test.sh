#!/usr/bin/env bash
# gate/test.sh — the test rung and the entry point for focused suite runs.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/gate/_gate.sh"

gate_quiet_reexec "$@"
gate_require_file "scripts/test/test.sh" "the test worker"
# No gate lock here: fastgate's queue shares the machine between runs, and a Cargo shard (--only,
# --skip) has the memory lid of its own.
exec bash "$CTL_ROOT/scripts/test/test.sh" "$@"
