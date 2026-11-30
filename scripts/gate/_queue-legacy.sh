#!/usr/bin/env bash
# Legacy is a separate mode. It never upgrades a lock held by a queued child.

fg_queue_require_drained() {
  local entry
  for entry in "$FG_QUEUE_STATE/pending/"*; do
    if [[ -e $entry || -L $entry ]]; then
      fg_queue_unavailable "run ${entry##*/} has unsettled evidence. Verify its retirement before starting legacy"
    fi
  done
}

fg_queue_legacy_lock() {
  local home="${FG_QUEUE_STATE%/.local/state/fast-gate-dev}" lock
  lock="$home/.cache/fast-gate-agent/full-suite.lock"
  mkdir -p -- "${lock%/*}" || fg_queue_unavailable "cannot create the legacy lock directory"
  [[ ! -L $lock ]] || fg_queue_unavailable "the legacy lock is a symlink"
  [[ ! -e $lock || ( -f $lock && -O $lock ) ]] ||
    fg_queue_unavailable "the legacy lock is not an owned regular file"
  printf '%s\n' "$lock"
}

fg_queue_legacy_body() {
  local worktree=$1
  shift
  [[ $# -gt 0 && $1 == -- ]] || fg_queue_unavailable "expected -- followed by a legacy command"
  shift
  (( $# )) || fg_queue_unavailable "the legacy job has no command"
  cd -- "$worktree" || fg_queue_unavailable "cannot enter the selected worktree"
  if [[ -z ${GATE_LID:-} ]]; then
    test_settings_prepare
    CTL_ROOT="$worktree" gate_lock_take "gate-queue legacy"
    gate_lid_reexec "$run_wrapper" legacy-body "$worktree" -- "$@"
  fi
  [[ ${GATE_LID:-} =~ ^[1-9][0-9]*$ ]] ||
    fg_queue_unavailable "legacy heavy work needs an available systemd memory lid"
  export FG_CTL_LEGACY=1
  exec "$@"
}
