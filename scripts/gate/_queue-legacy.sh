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

fg_queue_fence_take() {
  local mode=$1 fd=$2 name=$3 path=$4
  if flock -n "$mode" "$fd"; then return; fi
  [[ $mode == -s ]] || fg_queue_unavailable "$name is busy"
  say "· gate queue: waiting for $name ($path)" >&2
  flock -s "$fd" || fg_queue_unavailable "cannot take $name ($path)"
}

# Match legacy's lock order. The wrapper and its pin share both descriptors,
# so dropping out of the outer shell alone cannot unfence the pin.
fg_queue_legacy_fence() {
  local mode=$1 lock
  lock=$(fg_queue_legacy_lock) || exit 3
  exec {FG_QUEUE_HEAVY_FD}>>"$lock" || fg_queue_unavailable "cannot open the legacy lock"
  fg_queue_fence_take "$mode" "$FG_QUEUE_HEAVY_FD" "the legacy heavy lock" "$lock"
  gate_lock_open
  fg_queue_fence_take "$mode" "$GATE_LOCK_FD" "the legacy gate" "$GATE_LOCK_FILE"
}

# A flock -o parent keeps the lock even though none of its descriptors reaches
# CTL. Match the held inode in the caller's process tree before joining the lock
# order. Wait normally for locks held by unrelated processes.
fg_queue_refuse_outer_lock() {
  local lock identity major minor inode key pid=$BASHPID
  lock=$(fg_queue_legacy_lock) || exit 3
  [[ -f $lock ]] || return 0
  identity=$(stat -c '%Hd %Ld %i' -- "$lock") || fg_queue_unavailable "cannot identify the legacy heavy lock"
  read -r major minor inode <<< "$identity"
  printf -v key '%02x:%02x:%s' "$major" "$minor" "$inode"
  if ! awk -v key="$key" '$2 == "FLOCK" && $6 == key { seen=1 } END { exit !seen }' /proc/locks; then
    return 0
  fi
  while (( pid > 1 )); do
    if awk -v key="$key" '$1 == "lock:" && $3 == "FLOCK" && $7 == key { found=1; exit } END { exit !found }' \
      /proc/"$pid"/fdinfo/* 2>/dev/null; then
      fg_queue_unavailable "an outer flock holds $lock. Run ctl directly so it can take its own heavy-run lock"
    fi
    pid=$(awk '$1 == "PPid:" { print $2 }' "/proc/$pid/status" 2>/dev/null) || break
  done
}

fg_queue_legacy_body() {
  local worktree=$1
  shift
  [[ $# -gt 0 && $1 == -- ]] || fg_queue_unavailable "expected -- followed by a legacy command"
  shift
  (( $# )) || fg_queue_unavailable "the legacy job has no command"
  fg_queue_verify_legacy_lock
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
