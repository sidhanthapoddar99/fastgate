#!/usr/bin/env bash
# A run holds mode.lock through settlement. The transition lock serializes
# route changes, so deactivation can close admission even under steady load.

fg_queue_mode_open() {
  exec {mode_fd}>>"$FG_QUEUE_STATE/mode.lock" || fg_queue_unavailable "cannot open the mode interlock"
}

fg_queue_mode_take() {
  fg_queue_mode_open
  if [[ $1 == -s ]]; then
    fg_queue_shared_lock "$mode_fd" "the mode interlock" "$FG_QUEUE_STATE/mode.lock"
  else
    flock "$@" "$mode_fd" || fg_queue_unavailable "the mode interlock is busy"
  fi
}

fg_queue_transition_take() {
  fg_queue_open_lock transition
  exec {transition_fd}>>"$FG_QUEUE_STATE/transition.lock" ||
    fg_queue_unavailable "cannot open the route transition lock"
  flock -n -x "$transition_fd" ||
    fg_queue_unavailable "the queue route is changing. Retry after activation or deactivation finishes"
}

fg_queue_is_draining() {
  [[ -e $FG_QUEUE_STATE/draining || -L $FG_QUEUE_STATE/draining ]]
}

fg_queue_has_active() {
  [[ -e $FG_QUEUE_STATE/active || -L $FG_QUEUE_STATE/active ]]
}

fg_queue_require_accepting() {
  if fg_queue_is_draining; then
    fg_queue_unavailable "deactivation is draining. Retry after ctl gate-queue deactivate finishes"
  fi
}

fg_queue_admission_take() {
  fg_queue_require_accepting
  fg_queue_mode_take -s
  # Once the record says draining, a new run cannot join. An earlier run
  # retains its mode lock so deactivation waits for its eventual settlement.
  fg_queue_require_accepting
}

# The route is active, draining, or legacy. Moving the active file closes the
# active route atomically, including for callers that only check that file.
fg_queue_begin_drain() {
  local draining="$FG_QUEUE_STATE/draining" active="$FG_QUEUE_STATE/active"
  if fg_queue_is_draining; then
    fg_queue_file "$draining" || fg_queue_unavailable "the deactivation record is untrusted"
  fi
  if fg_queue_has_active; then
    fg_queue_file "$active" || fg_queue_unavailable "the active pin record is untrusted"
    mv -T -- "$active" "$draining" || fg_queue_unavailable "cannot begin deactivation"
  elif ! fg_queue_is_draining; then
    (set -o noclobber; : > "$draining") || fg_queue_unavailable "cannot begin deactivation"
  fi
}

fg_queue_deactivate() {
  local wait_seconds=600
  fg_queue_transition_take
  fg_queue_begin_drain
  fg_queue_mode_open
  if ! flock -n -x "$mode_fd"; then
    say "· gate queue: waiting for queued work to settle and release the mode interlock (up to $wait_seconds seconds)" >&2
    flock -w "$wait_seconds" -x "$mode_fd" ||
      fg_queue_unavailable "deactivation is still draining. Check ctl gate-queue status, then retry deactivate"
  fi
  # A pre-drain CTL can publish an active record when it wins mode.lock.
  # Fold it into the drain now that no other mode change can write it.
  if fg_queue_has_active; then fg_queue_begin_drain; fi
  fg_queue_require_drained
  rm -- "$FG_QUEUE_STATE/draining" || fg_queue_unavailable "cannot finish deactivation"
  say "legacy is the default"
}
