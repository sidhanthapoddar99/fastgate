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

fg_queue_plan() {
  local requested_threads=$1
  local width=$FG_QUEUE_PROFILE_WIDTH memory=$FG_QUEUE_PROFILE_MEMORY
  local threads cores build=${FG_CTL_REQUEST_BUILD_JOBS-${TEST_BUILD_JOBS:-}} tests=${RUST_TEST_THREADS:-}
  cores=$(test_core_count "$(test_allowed_cores)")
  (( width <= cores )) || width=$cores
  threads="1-$width"
  if [[ ${FG_LANDING_QUEUE:-} == landing && ${CTL_MERGE:-} == 1 ]]; then
    (( width >= 8 )) || fg_queue_unavailable "a landing needs at least 8 threads (profile offers $width)"
    threads="8-$width"
  fi
  if [[ -n $requested_threads ]]; then
    [[ $requested_threads =~ ^[1-9][0-9]{0,3}$ ]] || fg_queue_unavailable "invalid exact thread count"
    (( requested_threads <= width )) || fg_queue_unavailable "--threads exceeds the available width ($width)"
    if [[ ${FG_LANDING_QUEUE:-} == landing && ${CTL_MERGE:-} == 1 ]]; then
      (( requested_threads >= 8 )) || fg_queue_unavailable "a landing needs at least 8 threads"
    fi
    width=$requested_threads
    threads=$requested_threads
  fi
  [[ -z ${TEST_MEMORY:-} ]] || memory=$(test_memory_budget_mib)
  if [[ -z $build ]]; then
    build=$(( memory / TEST_JOB_MIB ))
    (( build >= 1 )) || build=1
  fi
  [[ $build =~ ^[1-9][0-9]{0,3}$ ]] || fg_queue_unavailable "the compiler job limit must be positive"
  [[ -n $tests ]] || tests=$width
  [[ $tests =~ ^[1-9][0-9]{0,4}$ ]] || fg_queue_unavailable "RUST_TEST_THREADS must be positive"
  printf '%s %s %s %s %s\n' "$memory" "$width" "$build" "$tests" "$threads"
}

# Only the repository's own workers have a comparable default workload. A cached,
# staged-only or partial gate can return success after much less work.
fg_queue_worker_key() {
  local source=$1 label=$2 width=$3 build=$4 tests=$5
  shift 5
  [[ $source == active && $1 == bash && ${2:-} == "$CTL_ROOT/"* ]] || return 1
  fg_gate_cache_requested && return 1
  local script=${2#"$CTL_ROOT/"} arg full=0 rerun=${CTL_MERGE:-0} digest help
  shift 2
  case "$label:$script" in
    test:scripts/test/test.sh|parity:scripts/test/parity.sh|typecheck:scripts/gate/typecheck.sh) ;;
    lint:scripts/gate/lint.sh)
      for arg; do [[ $arg != --staged ]] || return 1; done ;;
    gate-all:scripts/gate/all.sh|gate-static:scripts/gate/all.sh|gate-dynamic:scripts/gate/all.sh)
      for arg; do
        case "$arg" in --all) full=1 ;; --rerun) rerun=1 ;; esac
      done
      [[ $full == 1 && $rerun == 1 ]] || return 1 ;;
    *) return 1 ;;
  esac
  help=$(timeout 5s "$FG_QUEUE_BINARY" queue exec --help 2>/dev/null) || return 1
  [[ $help == *'--estimate <KEY>'* ]] || return 1
  (( build <= width )) || build=$width
  (( tests <= width )) || tests=$width
  digest=$(printf '%s\0' ctl-resource-v1 "$label" "$width" "$build" "$tests" "${CTL_MERGE:-0}" "$@" | sha256sum) ||
    return 1
  printf 'ctl-%.60s\n' "$digest"
}

fg_queue_run() {
  local source=$1 label=$2 worktree=$3
  local GATE_CHECKOUT_FD FG_QUEUE_HEAVY_FD GATE_LOCK_FD
  local requested_threads= requested_memory= short=0 estimate=
  shift 3
  if [[ $1 == --resources ]]; then
    requested_threads=$2 requested_memory=$3 short=$4 estimate=$5
    shift 5
  fi
  [[ $1 == -- ]] || fg_queue_unavailable "expected -- followed by a command"
  shift
  (( $# )) || fg_queue_unavailable "the queue job has no command"
  cd -- "$worktree" || fg_queue_unavailable "cannot enter the selected worktree"
  test_settings_prepare "" "" "$requested_memory"
  local plan memory width build tests threads
  plan=$(fg_queue_plan "$requested_threads") || exit "$?"
  read -r memory width build tests threads <<< "$plan"
  local test_cache=0 checkout_lock=-s
  if fg_gate_cache_requested && fg_queue_pin_has_test_cache "$worktree"; then
    test_cache=1
    checkout_lock=-x
  fi
  gate_checkout_busy_take "$worktree" "$checkout_lock"
  fg_queue_legacy_fence -s
  if [[ -z $estimate ]]; then
    estimate=$(fg_queue_worker_key "$source" "$label" "$width" "$build" "$tests" "$@") || estimate=
  fi
  fg_queue_execute "$source" "$label" "$worktree" "$test_cache" "$threads" "$memory" \
    "$width" "$build" "$tests" "$short" "$estimate" "$@"
}

fg_queue_execute() {
  local source=$1 label=$2 worktree=$3 test_cache=$4 threads=$5 memory=$6
  local width=$7 build=$8 tests=$9 short=${10} estimate=${11}
  shift 11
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
  local -a options=() scope_mode=()
  if [[ ${CTL_MERGE:-} == 1 && ${FG_LANDING_QUEUE:-} != prepare ]]; then options+=(--landing); fi
  [[ $short != 1 ]] || options+=(--edit)
  [[ ${FG_LANDING_POSTSUBMIT:-} != 1 ]] || options+=(--speculative)
  if [[ -n $estimate ]]; then
    options+=("--estimate=$estimate")
    scope_mode=(estimated)
  fi
  [[ $threads != "$width" ]] || scope_mode+=(exact-threads)
  # Keep the wrapper alive when the foreground process group is interrupted.
  trap 'interrupted=1' INT
  : > "$staged/exec.json"
  mv -T -- "$staged" "$session"
  if (( interrupted )); then rc=130
  else
    fg_queue_follow_log "$session" "$parent" &
    reader=$!
    "$FG_QUEUE_BINARY" queue exec --json --run "$id" --target "$label" \
      --threads "$threads" --memory "${memory}MiB" "${options[@]}" -- \
      bash "$CTL_ROOT/scripts/gate/queue-enter.sh" "$session" "$worktree" \
        "$(( memory * 1048576 ))" "$width" "$build" "$tests" "${scope_mode[@]}" -- "$@" > "$session/exec.json" || rc=$?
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
  [[ ${1:-} != --resources ]] || fg_queue_unavailable "requesting queue resources requires an active queue pin"
  [[ ${FG_LANDING_QUEUE:-} != landing ]] || fg_queue_unavailable "a queued landing needs an active queue pin"
  [[ ${FG_LANDING_POSTSUBMIT:-} != 1 ]] || fg_queue_unavailable "postsubmit needs a preemptible active queue pin"
  fg_queue_start_legacy "$worktree" "$@"
}

fg_queue_trial() {
  local label=$1 worktree=$2 source=trial pin
  shift 2
  fg_queue_admission_take
  fg_queue_profile "$1" "$2" "$3" || fg_queue_unavailable "the trial pin or resource profile is invalid"
  # A trial of the exact active pin in this checkout can measure the native
  # suite without changing activation or admitting a new runner binary.
  pin=$FG_QUEUE_BINARY
  if [[ $worktree == "$CTL_ROOT" ]] && (fg_queue_active_pin && [[ $FG_QUEUE_BINARY == "$pin" ]]); then
    source=active-trial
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
