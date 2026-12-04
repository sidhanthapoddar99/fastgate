#!/usr/bin/env bash
# Native gate admission takes its own leases. Keep the CTL handoff and legacy
# fences around that supervisor without placing it inside a second lease.
# The route is opt-in: GATE_NATIVE=1 in the TESTING settings. Unset or 0 returns
# 125 before any queue or pin work, so the CTL ladder runs; any other value refuses.
fg_gate_native_ladder() (
  case ${GATE_NATIVE:-0} in
    1) ;;
    0) return 125 ;;
    *) die "GATE_NATIVE wants 0 or 1 (got: $GATE_NATIVE)" ;;
  esac
  [[ -z ${FG_CTL_QUEUE_SESSION:-}${FG_CTL_LEGACY:-}${GATE_LID:-} ]] || return 125
  fg_queue_open_state
  fg_queue_has_active || return 125
  fg_queue_refuse_outer_lock
  fg_queue_admission_take
  fg_queue_active_pin || fg_queue_unavailable "the active pin could not be verified"
  local help
  help=$("$FG_QUEUE_BINARY" gate --help) || fg_queue_unavailable "the active pin could not describe its gate"
  [[ $help == *--max-threads* && $help == *--max-memory* ]] || return 125
  # The native supervisor acquires the checkout lock exclusively.
  fg_queue_legacy_fence -s
  source "$CTL_ROOT/scripts/gate/_queue-fd.sh"
  local cores width=$FG_QUEUE_PROFILE_WIDTH memory=$FG_QUEUE_PROFILE_MEMORY requested rc=0 fence_copies owner=$BASHPID
  fence_copies=$(fg_queue_fence_copies "$owner" "$mode_fd" "$FG_QUEUE_HEAVY_FD" "$GATE_LOCK_FD") ||
    fg_queue_unavailable "cannot verify the acquired native gate fences"
  cores=$(test_core_count "$(test_allowed_cores)") || fg_queue_unavailable "cannot read available CPUs"
  (( width <= cores )) || width=$cores
  if [[ -n ${TEST_MEMORY:-} ]]; then
    requested=$(test_memory_budget_mib) || return 2
    (( memory <= requested )) || memory=$requested
  fi
  # Preserve a private Go fixture cache for the Rust suite and reject an
  # inherited setting that would turn off the native containment guard.
  export FASTGATE_GUARD=required
  if [[ ${FG_LANDING_TIMINGS:-} == 1 ]]; then set -- --json "$@"; fi
  FG_CTL_FENCE_COPIES="$fence_copies" FG_TEST_RUNTIME="$CTL_ROOT/apps/fastgate/target/fixture-runtime" fg_gate_go_fixture \
    "$FG_QUEUE_BINARY" gate --config "$CTL_ROOT/fastgate.toml" \
    --max-threads "$width" --max-memory "${memory}MiB" "$@" || rc=$?
  (( rc != 125 )) || fg_queue_unavailable "the active pin returned an invalid gate verdict"
  return "$rc"
)

# The native test worker starts a command under its own verified scope.
# Nested parity captures must stay under that scope's slice.
fg_gate_payload() {
  local scope memory=${FASTGATE_LEASE_MEMORY:-} id=${FASTGATE_LEASE:-}
  source "$CTL_ROOT/scripts/gate/_queue-scope.sh"
  if ! scope=$(fg_queue_payload_slice "$id" "$memory"); then
    fg_queue_unavailable "the native gate target has no verified capped scope"
  fi
  FG_GATE_ROUTE=queued
  FG_GATE_PAYLOAD_SLICE=$scope
}
