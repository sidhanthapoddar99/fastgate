#!/usr/bin/env bash
# Verify and archive evidence before releasing a gate registration.

fg_queue_archive() {
  local session=$1 id=${1##*/}
  mv -T -- "$session" "$FG_QUEUE_STATE/receipts/$id" ||
    fg_queue_unavailable "cannot retain the settled receipt for $id"
  say "· gate queue receipt: $FG_QUEUE_STATE/receipts/$id/exec.json" >&2
}

fg_queue_diagnostics() {
  if fg_queue_file "$1"; then
    jq -r '.diagnostics[]?.rendered // empty |
      sub("`fast-?gate queue exec --memory`"; "`ctl gate --memory` or `TEST_MEMORY`")' "$1" >&2 2>/dev/null || true
  fi
}

fg_queue_postsubmit_preempted() {
  local directory=${FG_LANDING_POSTSUBMIT_DIR:-}
  [[ ${FG_LANDING_POSTSUBMIT:-} == 1 && $directory == /* ]] || return 0
  fg_queue_private_dir "$directory" || return 0
  (set -o noclobber; umask 077; printf 'cancelled\n' > "$directory/queue-preempted") || true
}

fg_queue_postsubmit_admission() {
  local directory=${FG_LANDING_POSTSUBMIT_DIR:-}
  [[ ${FG_LANDING_POSTSUBMIT:-} == 1 && $directory == /* && -n $1 ]] || return 0
  fg_queue_private_dir "$directory" || return 0
  [[ ! -e $directory/queue-admission.json ]] || return 0
  (set -o noclobber; umask 077; printf '%s\n' "$1" > "$directory/queue-admission.json") || true
}

# After the exact pin exits, or under the exclusive mode lock during recovery,
# check the ledger and manager for any work still registered for this ID.
# Returns 1 for an unreadable request, 2 for an unreadable or damaged queue,
# 3 when the queue lists the run, 4 for an unreadable unit list and 5 when a
# launch unit for the run is still loaded.
fg_queue_no_live_work() {
  local session=$1 id=${1##*/} worktree binary key snapshot units
  fg_queue_file "$session/request" || return 1
  { IFS= read -r worktree && IFS= read -r binary; } < "$session/request" || return 1
  key=${binary%/binary}; key=${key##*/}
  [[ $worktree == /* && $binary == "$FG_QUEUE_STATE/pins/$key/binary" ]] || return 1
  (
    fg_queue_pin "$key" && cd -- "$worktree" && timeout 5s "$binary" queue --json
  ) > "$session/settle-queue.json" || return 2
  snapshot="$session/settle-queue.json"
  jq -e '
    .ok and (.queue | (.running | type) == "array" and
      (.waiting | type) == "array" and .damaged == [])
  ' "$snapshot" >/dev/null || return 2
  jq -e --arg id "$id" '
    all(.queue.running[], .queue.waiting[]; .run != $id)
  ' "$snapshot" >/dev/null || return 3
  units=$(timeout 5s systemctl --user list-units --all --plain --no-pager --no-legend --type=scope,slice) ||
    return 4
  [[ $units != *"fast-gate launch $id+"* ]] || return 5
}

fg_queue_no_launch() {
  local session=$1
  [[ ! -e $session/payload-start && ! -L $session/payload-start ]] || return 1
  fg_queue_no_live_work "$session" || return 1
  [[ ! -e $session/payload-start && ! -L $session/payload-start ]]
}

# Sets the caller's rc from the pin's recorded exit, or keeps its default.
# A recorded zero contradicts a missing verdict, because a pin that exits 0
# has written its whole receipt first.
fg_queue_read_pin_exit() {
  local session=$1 id=${1##*/}
  fg_queue_file "$session/pin-exit" || return 0
  IFS= read -r rc < "$session/pin-exit" || fg_queue_unavailable "run $id has an incomplete pin exit record"
  [[ $rc =~ ^[1-9][0-9]{0,2}$ ]] && (( rc <= 255 )) ||
    fg_queue_unavailable "run $id has a contradictory pin exit record"
}

fg_queue_never_launched() {
  local session=$1 rc=$2 id=${1##*/} receipt="$1/exec.json"
  if [[ -e $receipt || -L $receipt ]]; then
    fg_queue_file "$receipt" || fg_queue_unavailable "run $id has an untrusted queue receipt"
  fi
  fg_queue_diagnostics "$receipt"
  if (( rc == 0 )) ||
     jq -e 'has("exec") and .exec != null' "$receipt" >/dev/null 2>&1 ||
     ! fg_queue_no_launch "$session"; then
    printf '✗ gate queue: could not prove run %s never launched. Keep its registration until retirement is proved\n' "$id" >&2
    (( rc == 130 )) && exit 130
    exit 3
  fi
  printf '%s\n' "$rc" > "$session/never-launched"
  if jq -e 'any(.diagnostics[]?; .code == "FG8005")' "$receipt" >/dev/null 2>&1; then
    fg_queue_postsubmit_preempted
  fi
  if [[ ${FG_LANDING_POSTSUBMIT:-} == 1 ]]; then
    local admission
    if admission=$(jq -cer 'first(.diagnostics[]? |
      select(.code as $code | ["FG8004", "FG8006", "FG8030", "FG8031", "FG8032"] | index($code))) |
      {code, cause}' "$receipt" 2>/dev/null); then
      fg_queue_postsubmit_admission "$admission"
    fi
  fi
  fg_queue_archive "$session"
  say "· gate queue: run $id never launched its payload" >&2
  (( rc == 130 )) && exit 130
  exit 3
}

fg_queue_started_exit() {
  local session=$1 rc=$2 id=${1##*/} receipt="$1/exec.json" exit_code
  fg_queue_relay_log "$receipt" "$id" ||
    fg_queue_unavailable "run $id retired but its output could not be relayed"
  (( rc != 130 )) || exit 130
  exit_code=$(jq -er '.exec.exit_code | select(type == "number" and . >= 0 and . <= 255 and floor == .)' "$receipt") ||
    exit_code=$rc
  if (( exit_code == 0 )); then
    jq -e '.exec.exit_code == 0 and .exec.signal == null' "$receipt" >/dev/null && (( rc == 0 )) ||
      fg_queue_unavailable "run $id supplied no passing payload verdict"
    fg_queue_publish_gate_receipts "$session"
  fi
  say "· gate queue: run $id settled, exit $exit_code" >&2 || true
  exit "$exit_code"
}

fg_queue_publish_gate_receipts() {
  local session=$1 worktree staging="$1/gate-receipts"
  [[ -e $staging || -L $staging ]] || return 0
  if ! (fg_queue_file "$session/request" &&
        IFS= read -r worktree < "$session/request" &&
        [[ $worktree == /* ]] && cd -- "$worktree" &&
        gate_receipt_publish "$staging"); then
    say "· gate queue: could not publish this run's staged gate receipts" >&2 || true
  fi
}

fg_queue_retry_receipt() {
  local session=$1 rc=$2 ceiling=$3 receipt="$1/exec.json"
  # The pin only marks a retry after proving the capped grant and retirement.
  [[ $rc == 3 && ! -e $session/scope-refused && ! -L $session/scope-refused ]] &&
    fg_queue_file "$receipt" &&
    fg_queue_retired_receipt "$receipt" "$rc" &&
    jq -e --arg id "${session##*/}" --argjson ceiling "$ceiling" '
      .command == "queue exec" and .ok == false and
      (.exec | .run == $id and .signal == null and
        .requested.memory == $ceiling and .retry_memory == $ceiling and
        (.memory | type == "number" and . > 0 and . < $ceiling and floor == .))
    ' "$receipt" >/dev/null
}

fg_queue_receipt() {
  local session=$1 id=${1##*/} rc=$2 receipt="$1/exec.json" ended
  ended=$(jq -er --arg id "$id" --argjson rc "$rc" '
    select(.exec.run == $id and .exit_code == $rc) | .exec.ended
  ' "$receipt" 2>/dev/null) || fg_queue_never_launched "$session" "$rc"
  local started="$session/payload-start"
  if [[ -e $started && -e $session/scope-refused ]]; then
    fg_queue_unavailable "run $id supplied contradictory handoff evidence"
  fi
  case "$ended" in
    exited)
      if [[ ! -f $started ]]; then
        (( rc != 0 )) || fg_queue_unavailable "run $id supplied a pass without a payload handoff"
        printf '%s\n' "$rc" > "$session/never-launched"
      fi ;;
    not-run)
      [[ ! -e $started && ! -L $started ]] && (( rc == 3 || rc == 130 )) &&
        jq -e '.exec | has("exit_code") and .exit_code == null' "$receipt" >/dev/null ||
        fg_queue_unavailable "run $id supplied contradictory start evidence"
      printf '%s\n' "$rc" > "$session/never-launched" ;;
    cancelled)
      (( rc == 130 || rc == 3 )) || fg_queue_unavailable "run $id supplied contradictory cancellation evidence"
      if jq -e '.exec.class == "speculative"' "$receipt" >/dev/null; then fg_queue_postsubmit_preempted; fi ;;
    retired)
      fg_queue_retired_receipt "$receipt" "$rc" ||
        fg_queue_unavailable "run $id supplied contradictory retirement evidence" ;;
    *) fg_queue_unavailable "run $id ended as $ended. Confirm retirement before using legacy" ;;
  esac
  fg_queue_archive "$session"
  session="$FG_QUEUE_STATE/receipts/$id"
  receipt="$session/exec.json"
  (( rc == 0 )) || fg_queue_diagnostics "$receipt"
  if [[ $ended == exited && -f $session/payload-start && ! -e $session/scope-refused ]]; then
    fg_queue_started_exit "$session" "$rc"
  fi
  if [[ $ended == exited || $ended == retired || $ended == cancelled ]]; then
    fg_queue_relay_log "$receipt" "$id" || true
  fi
  if [[ -f $session/never-launched ]]; then
    say "· gate queue: run $id never launched its payload" >&2
    (( rc == 130 )) || exit 3
  fi
  say "· gate queue: run $id settled, exit $rc" >&2 || true
  exit "$rc"
}

# A launched run whose wrapper died before writing its receipt, for example
# after an OOM kill, has no verdict to settle and cannot prove it never
# launched. Settle holds the exclusive mode lock, and every wrapper holds the
# shared mode lock until it settles, with its pin inheriting that lock, so no
# wrapper or pin of the run is alive. Every payload process runs inside the
# run's launch unit, so the manager check covers the payload. A process scan
# by command line is not used: the settle command itself carries the same ID,
# and a payload that rewrote its arguments would escape the scan.
fg_queue_retired() {
  local session=$1 id=${1##*/} receipt="$1/exec.json" rc=3 why
  if [[ -e $receipt || -L $receipt ]]; then
    fg_queue_file "$receipt" || fg_queue_unavailable "run $id has an untrusted queue receipt"
    if jq -e '.exit_code | type == "number"' "$receipt" >/dev/null 2>&1; then
      fg_queue_unavailable "run $id has a terminal verdict. Use settle $id"
    fi
  fi
  fg_queue_read_pin_exit "$session"
  fg_queue_diagnostics "$receipt"
  fg_queue_no_live_work "$session" || {
    case $? in
      1) why="its registration request could not be read" ;;
      2) why="the pinned queue could not be read or reports damaged entries" ;;
      3) why="the queue still lists it" ;;
      4) why="the user manager's units could not be listed" ;;
      *) why="its launch unit is still loaded" ;;
    esac
    fg_queue_unavailable "could not prove run $id retired: $why. Keep its registration until retirement is proved"
  }
  printf '3\n' > "$session/retired"
  fg_queue_archive "$session"
  say "· gate queue: run $id retired without a verdict; nothing from it is still running" >&2
  exit 3
}

fg_queue_settle() {
  local mode="" session rc
  case ${1:-} in --not-launched|--retired) mode=$1; shift ;; esac
  [[ $# == 1 && $1 =~ ^ctl-[a-zA-Z0-9]{8}$ ]] ||
    fg_queue_unavailable "settle needs one exact gate queue run ID"
  session="$FG_QUEUE_STATE/pending/$1"
  fg_queue_private_dir "$session" || fg_queue_unavailable "no owned registration for $1"
  case $mode in
    --not-launched)
      rc=3
      fg_queue_read_pin_exit "$session"
      fg_queue_never_launched "$session" "$rc" ;;
    --retired) fg_queue_retired "$session" ;;
  esac
  fg_queue_file "$session/exec.json" || fg_queue_unavailable "run $1 has no owned terminal receipt to settle"
  rc=$(jq -er '.exit_code | select(type == "number" and . >= 0 and . <= 255 and floor == .)' "$session/exec.json") ||
    fg_queue_unavailable "run $1 has no terminal verdict. Use settle --not-launched $1 to check that it never started, or settle --retired $1 when it started"
  fg_queue_receipt "$session" "$rc"
}
