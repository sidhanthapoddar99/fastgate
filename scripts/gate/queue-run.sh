#!/usr/bin/env bash
# The outer wrapper owns channel selection and receipts. The pinned binary owns admission.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"
source "$CTL_ROOT/scripts/gate/_lock.sh"
source "$CTL_ROOT/scripts/gate/_queue-legacy.sh"

run_wrapper="$CTL_ROOT/scripts/gate/queue-run.sh"
fg_queue_open_state

fg_queue_relay_log() {
  local receipt=$1 id=$2 home output canonical
  output=$(jq -er '.exec.output // empty' "$receipt") || return 1
  home=${FASTGATE_HOME:-${HOME:-${FG_QUEUE_STATE%/.local/state/fast-gate-dev}}/.fastgate}
  [[ $home == /* ]] || return 1
  home=$(realpath -e -- "$home") || return 1
  [[ $output == "$home/queue/v1/output/$id+"*.log && "$output/" != */.cswap/* ]] || return 1
  canonical=$(realpath -e -- "$output") || return 1
  [[ $canonical == "$output" ]] && fg_queue_file "$output" || return 1
  cat -- "$output"
}

fg_queue_receipt() {
  local session=$1 id=${1##*/} rc=$2 receipt="$1/exec.json" ended
  ended=$(jq -er --arg id "$id" 'select(.exec.run == $id) | .exec.ended' "$receipt") ||
    {
      jq -r '.diagnostics[]?.rendered // empty' "$receipt" >&2 || true
      printf '✗ gate queue: run %s has no terminal evidence. Keep its registration until retirement is proved\n' "$id" >&2
      (( rc == 130 )) && exit 130
      exit 3
    }
  case "$ended" in
    exited)
      [[ -f $session/payload-start || -f $session/scope-refused ]] ||
        fg_queue_unavailable "run $id exited before the wrapper recorded its handoff" ;;
    not-run)
      [[ ! -e $session/payload-start && $rc == 3 ]] ||
        fg_queue_unavailable "run $id supplied contradictory start evidence" ;;
    cancelled)
      (( rc == 130 || rc == 3 )) || fg_queue_unavailable "run $id supplied contradictory cancellation evidence" ;;
    retired)
      fg_queue_retired_receipt "$receipt" "$rc" ||
        fg_queue_unavailable "run $id supplied contradictory retirement evidence" ;;
    *)
      fg_queue_unavailable "run $id ended as $ended. Confirm retirement before using legacy" ;;
  esac
  local settled="$FG_QUEUE_STATE/receipts/$id" exit_code=$rc
  mv -T -- "$session" "$settled" || fg_queue_unavailable "cannot retain the settled receipt for $id"
  receipt="$settled/exec.json"
  say "· gate queue receipt: $receipt" >&2
  if [[ $ended == exited ]]; then
    fg_queue_relay_log "$receipt" "$id" ||
      fg_queue_unavailable "run $id retired but its output could not be relayed"
    if [[ -f $settled/scope-refused ]]; then
      fg_queue_unavailable "use ctl gate-queue legacy after checking the machine is drained"
    fi
    if (( rc != 130 )); then
      exit_code=$(jq -er '.exec.exit_code | select(type == "number" and . >= 0 and . <= 255 and floor == .)' "$receipt") ||
        exit_code=$rc
      if (( exit_code == 0 )); then
        jq -e '.exec.exit_code == 0' "$receipt" >/dev/null && (( rc == 0 )) ||
          fg_queue_unavailable "run $id supplied no passing payload verdict"
      fi
    fi
  elif [[ $ended == retired ]]; then
    fg_queue_relay_log "$receipt" "$id" || true
    jq -r '.diagnostics[]?.rendered // empty' "$receipt" >&2
  fi
  exit "$exit_code"
}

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
  local session id rc=0
  session=$(mktemp -d "$FG_QUEUE_STATE/pending/ctl-XXXXXXXX") ||
    fg_queue_unavailable "cannot register the queue invocation"
  id=${session##*/}
  printf '%s\n%s\n' "$worktree" "$FG_QUEUE_BINARY" > "$session/request"
  local -a priority=()
  [[ ${CTL_MERGE:-} != 1 ]] || priority=(--landing)
  gate_checkout_busy_take "$worktree"
  "$FG_QUEUE_BINARY" queue exec --json --run "$id" --target "$label" \
    --threads "1-$width" --memory "${memory}MiB" "${priority[@]}" -- \
    bash "$CTL_ROOT/scripts/gate/queue-enter.sh" "$session" "$worktree" \
      "$(( memory * 1048576 ))" "$width" "$build" "$tests" -- "$@" > "$session/exec.json" || rc=$?
  fg_queue_receipt "$session" "$rc"
}

fg_queue_activate() {
  [[ $# == 3 ]] || fg_queue_unavailable "activate needs a pin, thread ceiling and memory in MiB"
  fg_queue_require_drained
  fg_queue_profile "$@" || fg_queue_unavailable "the proposed pin and resource profile are invalid"
  local record
  record=$(mktemp "$FG_QUEUE_STATE/.active-XXXXXXXX")
  trap 'rm -f -- "$record"' RETURN
  printf '%s %s %s\n' "$1" "$2" "$3" > "$record"
  mv -T -- "$record" "$FG_QUEUE_STATE/active"
  trap - RETURN
  say "activated $1 at up to $2 threads and $3 MiB"
}

case "${1:-}" in
  active|trial)
    exec flock -s -o "$FG_QUEUE_STATE/mode.lock" bash "$run_wrapper" covered "$@" ;;
  covered)
    shift
    fg_queue_run "$@" ;;
  legacy)
    shift
    exec flock -x -o "$FG_QUEUE_STATE/mode.lock" bash "$run_wrapper" legacy-drained "$@" ;;
  legacy-drained)
    shift
    fg_queue_require_drained
    lock=$(fg_queue_legacy_lock) || exit 3
    exec flock -x -o "$lock" bash "$run_wrapper" legacy-body "$@" ;;
  legacy-body)
    shift
    fg_queue_legacy_body "$@" ;;
  settle)
    shift
    exec flock -x -o "$FG_QUEUE_STATE/mode.lock" bash "$run_wrapper" settle-locked "$@" ;;
  settle-locked)
    shift
    [[ $# == 1 && $1 =~ ^ctl-[a-zA-Z0-9]{8}$ ]] ||
      fg_queue_unavailable "settle needs one exact gate queue run ID"
    session="$FG_QUEUE_STATE/pending/$1"
    fg_queue_private_dir "$session" && fg_queue_file "$session/exec.json" ||
      fg_queue_unavailable "run $1 has no owned terminal receipt to settle"
    rc=$(jq -er '.exit_code | select(type == "number" and . >= 0 and . <= 255 and floor == .)' "$session/exec.json") ||
      fg_queue_unavailable "run $1 has no verified exit status"
    fg_queue_receipt "$session" "$rc" ;;
  activate)
    shift
    exec flock -x -o "$FG_QUEUE_STATE/mode.lock" bash "$run_wrapper" activate-drained "$@" ;;
  activate-drained)
    shift
    lock=$(fg_queue_legacy_lock) || exit 3
    exec flock -x -o "$lock" bash "$run_wrapper" activate-locked "$@" ;;
  activate-locked)
    shift
    fg_queue_activate "$@" ;;
  *) fg_queue_unavailable "invalid wrapper invocation" ;;
esac
