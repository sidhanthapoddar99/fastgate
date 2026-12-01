#!/usr/bin/env bash
# Parked branches can still run CTL without joining the mode interlock.

fg_queue_require_slots() {
  local root=$1 interlock=3d134f909c9183fa4fdc2adbee7fa1eb3d4adbbf
  local main index checkout branch slot
  local -a old=()
  wt_worktrees "$root" && (( ${#WT_LIST_PATH[@]} )) ||
    fg_queue_unavailable "cannot inspect checked-out worktree branches"
  main=${WT_LIST_PATH[0]}
  for index in "${!WT_LIST_PATH[@]}"; do
    checkout=${WT_LIST_PATH[index]}
    slot=${checkout#"$main/.worktrees/"}
    [[ $slot =~ ^slot-[0-9]+$ ]] || continue
    branch=${WT_LIST_BRANCH[index]}
    [[ -n $branch ]] || continue
    if ! wt_git "$checkout" merge-base --is-ancestor "$interlock" HEAD; then
      old+=("$slot ($branch)")
    fi
  done
  if (( ${#old[@]} )); then
    fg_queue_unavailable "activate needs the CTL interlock (3d134f90) in every occupied slot: ${old[*]}"
  fi
}
