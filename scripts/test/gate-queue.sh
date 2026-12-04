#!/usr/bin/env bash
# The test rung exercises the wrapper in fixture-owned state.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"

if [[ ${1:-} == --gate-payload ]]; then
  shift
  if (( $# != 0 )); then
    [[ $# == 2 && $1 == --presubmit-cases && -n $2 ]] || die "invalid queue fixture case selection"
  fi
  source "$CTL_ROOT/scripts/gate/_queue-native.sh"
  fg_gate_payload
else
  (( $# == 0 )) || die "the queue fixture worker takes no arguments"
  fg_gate_worker gate-queue-test "${BASH_SOURCE[0]}"
fi
require_tools bun
files=(./scripts/gate/tests/{queue,native-route,queue-rollout,queue-resources,queue-fence,check-source,lane-budget,landing-version}.test.ts)
if (( $# != 0 )); then
  exec bun --no-env-file scripts/gate/tests/presubmit-runner.ts "$2" "${files[@]}"
fi
exec bun --no-env-file test --concurrent --max-concurrency="${RUST_TEST_THREADS:-1}" "${files[@]}"
