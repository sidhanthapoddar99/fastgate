#!/usr/bin/env bash
# The test rung exercises the wrapper in fixture-owned state.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"

fg_gate_worker gate-queue-test "${BASH_SOURCE[0]}"
require_tools bun
exec bun --no-env-file test ./scripts/gate/tests/queue.test.ts ./scripts/gate/tests/queue-rollout.test.ts
