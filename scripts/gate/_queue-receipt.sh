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
    jq -r '.diagnostics[]?.rendered // empty' "$1" >&2 2>/dev/null || true
  fi
}

# After the exact pin exits, or under the exclusive mode lock during recovery,
# check the ledger and manager for any work still registered for this ID.
fg_queue_no_launch() {
  local session=$1 id=${1##*/} worktree binary key snapshot units
  [[ ! -e $session/payload-start && ! -L $session/payload-start ]] || return 1
  fg_queue_file "$session/request" || return 1
  { IFS= read -r worktree && IFS= read -r binary; } < "$session/request" || return 1
  key=${binary%/binary}; key=${key##*/}
  [[ $worktree == /* && $binary == "$FG_QUEUE_STATE/pins/$key/binary" ]] || return 1
  (
    fg_queue_pin "$key" && cd -- "$worktree" && timeout 5s "$binary" queue --json
  ) > "$session/settle-queue.json" || return 1
  snapshot="$session/settle-queue.json"
  jq -e --arg id "$id" '
    .ok and (.queue | (.running | type) == "array" and
      (.waiting | type) == "array" and .damaged == [] and
      all(.running[], .waiting[]; .run != $id))
  ' "$snapshot" >/dev/null || return 1
  units=$(timeout 5s systemctl --user list-units --all --plain --no-pager --no-legend --type=scope,slice) ||
    return 1
  [[ $units != *"fast-gate launch $id+"* &&
     ! -e $session/payload-start && ! -L $session/payload-start ]]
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
    fg_queue_publish_gate_receipts "$session" all
  elif (( exit_code == 1 && rc == 1 )) &&
       jq -e '.exec.exit_code == 1 and .exec.signal == null' "$receipt" >/dev/null; then
    fg_queue_publish_gate_receipts "$session" rungs
  fi
  say "· gate queue: run $id settled, exit $exit_code" >&2 || true
  exit "$exit_code"
}

fg_queue_publish_gate_receipts() {
  local session=$1 scope=$2 worktree staging="$1/gate-receipts"
  [[ -e $staging || -L $staging ]] || return 0
  if ! (fg_queue_file "$session/request" &&
        IFS= read -r worktree < "$session/request" &&
        [[ $worktree == /* ]] && cd -- "$worktree" &&
        gate_receipt_publish "$staging" "$scope"); then
    say "· gate queue: could not publish this run's staged gate receipts" >&2 || true
  fi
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
      (( rc == 130 || rc == 3 )) || fg_queue_unavailable "run $id supplied contradictory cancellation evidence" ;;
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

fg_queue_settle() {
  local no_launch=0 session rc
  if [[ ${1:-} == --not-launched ]]; then no_launch=1; shift; fi
  [[ $# == 1 && $1 =~ ^ctl-[a-zA-Z0-9]{8}$ ]] ||
    fg_queue_unavailable "settle needs one exact gate queue run ID"
  session="$FG_QUEUE_STATE/pending/$1"
  fg_queue_private_dir "$session" || fg_queue_unavailable "no owned registration for $1"
  if (( no_launch )); then
    rc=3
    if fg_queue_file "$session/pin-exit"; then
      IFS= read -r rc < "$session/pin-exit" || fg_queue_unavailable "run $1 has an incomplete pin exit record"
      [[ $rc =~ ^[1-9][0-9]{0,2}$ ]] && (( rc <= 255 )) ||
        fg_queue_unavailable "run $1 has a contradictory pin exit record"
    fi
    fg_queue_never_launched "$session" "$rc"
  fi
  fg_queue_file "$session/exec.json" || fg_queue_unavailable "run $1 has no owned terminal receipt to settle"
  rc=$(jq -er '.exit_code | select(type == "number" and . >= 0 and . <= 255 and floor == .)' "$session/exec.json") ||
    fg_queue_unavailable "run $1 has no terminal verdict. Use settle --not-launched $1 to check that it never started"
  fg_queue_receipt "$session" "$rc"
}
