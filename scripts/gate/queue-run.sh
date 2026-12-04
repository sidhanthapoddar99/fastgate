#!/usr/bin/env bash
# The outer wrapper owns channel selection and receipts. The pinned binary owns admission.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"
source "$CTL_ROOT/scripts/gate/_lock.sh"
source "$CTL_ROOT/scripts/gate/_queue-lock.sh"
source "$CTL_ROOT/scripts/gate/_queue-fd.sh"
source "$CTL_ROOT/scripts/gate/_queue-legacy.sh"
source "$CTL_ROOT/scripts/gate/_queue-mode.sh"
source "$CTL_ROOT/scripts/gate/_queue-output.sh"
source "$CTL_ROOT/scripts/gate/_queue-receipt.sh"
source "$CTL_ROOT/scripts/gate/_queue-slots.sh"
source "$CTL_ROOT/scripts/gate/_receipt.sh"
source "$CTL_ROOT/scripts/worktree/_pool.sh"

run_wrapper="$CTL_ROOT/scripts/gate/queue-run.sh"
fg_queue_open_state

fg_queue_run() {
  local source=$1 label=$2 worktree=$3
  local GATE_CHECKOUT_FD FG_QUEUE_HEAVY_FD GATE_LOCK_FD
  shift 3
  [[ $1 == -- ]] || fg_queue_unavailable "expected -- followed by a command"
  shift
  (( $# )) || fg_queue_unavailable "the queue job has no command"
  cd -- "$worktree" || fg_queue_unavailable "cannot enter the selected worktree"
  test_settings_prepare
  local width=$FG_QUEUE_PROFILE_WIDTH memory=$FG_QUEUE_PROFILE_MEMORY
  local cores build=${FG_CTL_REQUEST_BUILD_JOBS-${TEST_BUILD_JOBS:-}} tests=${RUST_TEST_THREADS:-}
  cores=$(test_core_count "$(test_allowed_cores)")
  (( width <= cores )) || width=$cores
  if [[ -n ${TEST_MEMORY:-} ]]; then
    local requested
    requested=$(test_memory_budget_mib) || fg_queue_unavailable "could not read the requested memory limit"
    if [[ $source == active ]] || (( requested < memory )); then memory=$requested; fi
  fi
  if [[ -z $build ]]; then
    build=$(( memory / TEST_JOB_MIB ))
    (( build >= 1 )) || build=1
  fi
  [[ $build =~ ^[1-9][0-9]{0,3}$ ]] || fg_queue_unavailable "the compiler job limit must be positive"
  [[ -n $tests ]] || tests=$width
  [[ $tests =~ ^[1-9][0-9]{0,4}$ ]] || fg_queue_unavailable "RUST_TEST_THREADS must be positive"
  local test_cache=0 checkout_lock=-s
  if fg_gate_cache_requested && fg_queue_pin_has_test_cache "$worktree"; then
    test_cache=1
    checkout_lock=-x
  fi
  gate_checkout_busy_take "$worktree" "$checkout_lock"
  fg_queue_legacy_fence -s
  fg_queue_execute "$source" "$label" "$worktree" "$memory" "$width" "$build" "$tests" "$test_cache" "$@"
}

fg_queue_execute() {
  local source=$1 label=$2 worktree=$3 memory=$4 width=$5 build=$6 tests=$7 test_cache=$8
  shift 8
  local staged session id rc=0 interrupted=0 parent=$BASHPID reader="" fence_copies
  fence_copies=$(fg_queue_fence_copies "$parent" "$mode_fd" "$FG_QUEUE_HEAVY_FD" "$GATE_LOCK_FD" "${GATE_CHECKOUT_FD:-}") ||
    fg_queue_unavailable "cannot verify the acquired queue fences"
  staged=$(mktemp -d "$FG_QUEUE_STATE/ctl-XXXXXXXX") ||
    fg_queue_unavailable "cannot register the queue invocation"
  id=${staged##*/}
  session="$FG_QUEUE_STATE/pending/$id"
  # Bind the pin and cache eligibility to the same checkout lock as this launch.
  printf '%s\n%s\n%s\n%s\n' "$worktree" "$FG_QUEUE_BINARY" "$test_cache" "$source" > "$staged/request"
  printf '%s\n' "$fence_copies" > "$staged/fence-copies"
  local -a priority=()
  [[ ${CTL_MERGE:-} != 1 ]] || priority=(--landing)
  # Keep the wrapper alive when the foreground process group is interrupted.
  trap 'interrupted=1' INT
  : > "$staged/exec.json"
  mv -T -- "$staged" "$session"
  if (( interrupted )); then rc=130
  else
    fg_queue_follow_log "$session" "$parent" &
    reader=$!
    "$FG_QUEUE_BINARY" queue exec --json --run "$id" --target "$label" \
      --threads "1-$width" --memory "${memory}MiB" "${priority[@]}" -- \
      bash "$CTL_ROOT/scripts/gate/queue-enter.sh" "$session" "$worktree" \
        "$(( memory * 1048576 ))" "$width" "$build" "$tests" -- "$@" > "$session/exec.json" || rc=$?
  fi
  printf '%s\n' "$rc" > "$session/.pin-exit"
  mv -T -- "$session/.pin-exit" "$session/pin-exit"
  if [[ -n $reader ]]; then
    wait "$reader" || { trap '' INT; wait "$reader" || true; }
  fi
  fg_queue_receipt "$session" "$rc"
}

fg_queue_activate() {
  [[ $# == 3 ]] || fg_queue_unavailable "activate needs a pin, thread ceiling and memory in MiB"
  fg_queue_transition_take
  fg_queue_require_accepting
  fg_queue_mode_take -n -x
  fg_queue_require_drained
  fg_queue_legacy_fence -x
  fg_queue_profile "$@" || fg_queue_unavailable "the proposed pin and resource profile are invalid"
  wt_init
  if [[ -d $WT_DIR ]]; then wt_lock; fi
  fg_queue_require_slots "$CTL_ROOT"
  local record
  record=$(mktemp "$FG_QUEUE_STATE/.active-XXXXXXXX")
  trap 'rm -f -- "$record"' RETURN
  printf '%s %s %s\n' "$1" "$2" "$3" > "$record"
  mv -T -- "$record" "$FG_QUEUE_STATE/active"
  trap - RETURN
  say "activated $1 at up to $2 threads and $3 MiB"
}

fg_queue_start_legacy() {
  local lock
  fg_queue_require_accepting
  fg_queue_require_drained
  lock=$(fg_queue_legacy_lock) || exit 3
  export FG_CTL_MODE_FD="$mode_fd"
  exec flock -x -o "$lock" bash "$run_wrapper" legacy-body "$@"
}

fg_queue_auto() {
  local label=$1 worktree=$2
  shift 2
  fg_queue_admission_take
  if fg_queue_has_active; then
    [[ $worktree == "$CTL_ROOT" ]] ||
      fg_queue_unavailable "run queued work from its own CTL checkout. Use an explicit trial to qualify another checkout"
    if ! fg_queue_active_pin; then
      fg_queue_require_accepting
      fg_queue_unavailable "the active pin is unavailable. After checking retirement, use ctl gate-queue legacy"
    fi
    fg_queue_run active "$label" "$worktree" "$@"
  fi
  fg_queue_require_accepting
  exec {mode_fd}>&-
  fg_queue_mode_take -x
  # Activation can win while we switch from a shared lock to an exclusive lock.
  if fg_queue_has_active; then
    exec {mode_fd}>&-
    exec bash "$run_wrapper" auto "$label" "$worktree" "$@"
  fi
  fg_queue_start_legacy "$worktree" "$@"
}

# Keep a staged native supervisor outside queue exec. Its own lanes admit against
# this profile; a CTL fallback still enters through the same verified trial.
fg_queue_trial_native() {
  local key=$1 width=$2 memory=$3
  shift 3
  [[ ${GATE_NATIVE:-0} == 1 && ${1:-} == -- && $# -ge 3 &&
    ( $2 == ./ctl || $2 == "$CTL_ROOT/ctl" ) ]] || return 0
  [[ $3 == gate || ( $3 == test && ${4:-} == fastgate && $# == 4 ) ]] || return 0
  exec {mode_fd}>&-
  FG_CTL_NATIVE_TRIAL_PIN=$key FG_CTL_NATIVE_TRIAL_WIDTH=$width FG_CTL_NATIVE_TRIAL_MEMORY=$memory \
    exec "${@:2}"
}

fg_queue_trial() {
  local label=$1 worktree=$2 source=trial pin
  shift 2
  fg_queue_admission_take
  fg_queue_profile "$1" "$2" "$3" || fg_queue_unavailable "the trial pin or resource profile is invalid"
  # A trial of the exact active pin in this checkout can measure the native
  # suite without changing activation or admitting a new runner binary.
  pin=$FG_QUEUE_BINARY
  if [[ $worktree == "$CTL_ROOT" ]]; then
    fg_queue_trial_native "$@"
    if (fg_queue_active_pin && [[ $FG_QUEUE_BINARY == "$pin" ]]); then
      source=active-trial
    fi
  fi
  fg_queue_run "$source" "$label" "$worktree" "${@:4}"
}

case "${1:-}" in
  auto)
    shift
    fg_queue_refuse_outer_lock
    fg_queue_auto "$@" ;;
  trial)
    shift
    fg_queue_refuse_outer_lock
    fg_queue_trial "$@" ;;
  legacy)
    shift
    fg_queue_refuse_outer_lock
    fg_queue_require_accepting
    fg_queue_mode_take -x
    fg_queue_start_legacy "$@" ;;
  legacy-body)
    shift
    fg_queue_legacy_body "$@" ;;
  settle)
    shift
    fg_queue_refuse_outer_lock
    fg_queue_mode_take -x
    fg_queue_settle "$@" ;;
  activate)
    shift
    fg_queue_activate "$@" ;;
  deactivate)
    fg_queue_deactivate ;;
  *) fg_queue_unavailable "invalid wrapper invocation" ;;
esac
