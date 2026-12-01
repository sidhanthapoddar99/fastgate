#!/usr/bin/env bash
# The outer wrapper owns channel selection and receipts. The pinned binary owns admission.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"
source "$CTL_ROOT/scripts/gate/_lock.sh"
source "$CTL_ROOT/scripts/gate/_queue-legacy.sh"
source "$CTL_ROOT/scripts/gate/_queue-output.sh"
source "$CTL_ROOT/scripts/gate/_queue-receipt.sh"
source "$CTL_ROOT/scripts/gate/_queue-slots.sh"
source "$CTL_ROOT/scripts/gate/_receipt.sh"
source "$CTL_ROOT/scripts/worktree/_pool.sh"

run_wrapper="$CTL_ROOT/scripts/gate/queue-run.sh"
fg_queue_open_state

fg_queue_run() {
  local route=$1 label=$2 worktree=$3
  shift 3
  if [[ $route == active ]]; then
    fg_queue_active_pin || fg_queue_unavailable "the active pin is unavailable. After checking retirement, use ctl gate-queue legacy"
  else
    fg_queue_profile "$1" "$2" "$3" || fg_queue_unavailable "the trial pin or resource profile is invalid"
    shift 3
  fi
  [[ $1 == -- ]] || fg_queue_unavailable "expected -- followed by a command"
  shift
  (( $# )) || fg_queue_unavailable "the queue job has no command"
  cd -- "$worktree" || fg_queue_unavailable "cannot enter the selected worktree"
  test_settings_prepare
  local width=$FG_QUEUE_PROFILE_WIDTH memory=$FG_QUEUE_PROFILE_MEMORY
  local cores build=${FG_CTL_REQUEST_BUILD_JOBS-${TEST_BUILD_JOBS:-}} tests=${RUST_TEST_THREADS:-}
  cores=$(test_core_count "$(test_allowed_cores)")
  (( width <= cores )) || width=$cores
  [[ -z ${TEST_MEMORY:-} ]] || memory=$(test_memory_budget_mib)
  if [[ -z $build ]]; then
    build=$(( memory / TEST_JOB_MIB ))
    (( build >= 1 )) || build=1
  fi
  [[ $build =~ ^[1-9][0-9]{0,3}$ ]] || fg_queue_unavailable "the compiler job limit must be positive"
  (( width <= build )) || width=$build
  [[ -n $tests ]] || tests=$width
  [[ $tests =~ ^[1-9][0-9]{0,4}$ ]] || fg_queue_unavailable "RUST_TEST_THREADS must be positive"
  gate_checkout_busy_take "$worktree"
  local staged session id rc=0 interrupted=0 parent=$BASHPID reader=""
  staged=$(mktemp -d "$FG_QUEUE_STATE/ctl-XXXXXXXX") ||
    fg_queue_unavailable "cannot register the queue invocation"
  id=${staged##*/}
  session="$FG_QUEUE_STATE/pending/$id"
  printf '%s\n%s\n' "$worktree" "$FG_QUEUE_BINARY" > "$staged/request"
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

fg_queue_mode_take() {
  # Keep the lock through the pin or legacy scope, even if its outer shell exits.
  exec {mode_fd}>>"$FG_QUEUE_STATE/mode.lock" || fg_queue_unavailable "cannot open the mode interlock"
  flock "$@" "$mode_fd" || fg_queue_unavailable "the mode interlock is busy"
}

fg_queue_start_legacy() {
  local lock
  fg_queue_require_drained
  lock=$(fg_queue_legacy_lock) || exit 3
  export FG_CTL_MODE_FD="$mode_fd"
  exec flock -x -o "$lock" bash "$run_wrapper" legacy-body "$@"
}

fg_queue_auto() {
  local label=$1 worktree=$2
  shift 2
  fg_queue_mode_take -s
  if [[ -e $FG_QUEUE_STATE/active || -L $FG_QUEUE_STATE/active ]]; then
    [[ $worktree == "$CTL_ROOT" ]] ||
      fg_queue_unavailable "run queued work from its own CTL checkout. Use an explicit trial to qualify another checkout"
    fg_queue_run active "$label" "$worktree" "$@"
  fi
  exec {mode_fd}>&-
  fg_queue_mode_take -x
  # Activation can win while we switch from a shared lock to an exclusive lock.
  if [[ -e $FG_QUEUE_STATE/active || -L $FG_QUEUE_STATE/active ]]; then
    exec {mode_fd}>&-
    exec bash "$run_wrapper" auto "$label" "$worktree" "$@"
  fi
  fg_queue_start_legacy "$worktree" "$@"
}

fg_queue_change_mode() {
  local action=$1 legacy_lock legacy_fd
  shift
  fg_queue_mode_take -n -x
  fg_queue_require_drained
  # Check work using the pre-queue guards as well.
  legacy_lock=$(fg_queue_legacy_lock) || exit 3
  exec {legacy_fd}>>"$legacy_lock" || fg_queue_unavailable "cannot open the legacy lock"
  flock -n -x "$legacy_fd" || fg_queue_unavailable "the legacy heavy lock is busy"
  gate_lock_open
  flock -n -x "$GATE_LOCK_FD" || fg_queue_unavailable "the legacy gate is busy"
  if [[ $action == activate ]]; then
    fg_queue_activate "$@"
  elif [[ ! -e $FG_QUEUE_STATE/active && ! -L $FG_QUEUE_STATE/active ]]; then
    say "legacy is the default"
  else
    fg_queue_file "$FG_QUEUE_STATE/active" || fg_queue_unavailable "the active pin record is untrusted"
    rm -- "$FG_QUEUE_STATE/active"
    say "legacy is the default"
  fi
}

case "${1:-}" in
  auto)
    shift
    fg_queue_refuse_outer_lock
    fg_queue_auto "$@" ;;
  trial)
    shift
    fg_queue_refuse_outer_lock
    fg_queue_mode_take -s
    fg_queue_run trial "$@" ;;
  legacy)
    shift
    fg_queue_refuse_outer_lock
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
  activate|deactivate)
    fg_queue_change_mode "$@" ;;
  *) fg_queue_unavailable "invalid wrapper invocation" ;;
esac
