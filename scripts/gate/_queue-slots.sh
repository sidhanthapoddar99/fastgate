#!/usr/bin/env bash
# Parked branches can still run CTL without joining the mode interlock.

fg_queue_activation_floor() { printf '%s\n' 54a6486a5cf91356496ebbc6d2bbcbe07fcf0b4a; }

fg_queue_require_slots() {
  local root=$1 floor main index checkout branch slot
  local -a old=()
  floor=$(fg_queue_activation_floor)
  wt_worktrees "$root" && (( ${#WT_LIST_PATH[@]} )) ||
    fg_queue_unavailable "cannot inspect checked-out worktree branches"
  main=${WT_LIST_PATH[0]}
  for index in "${!WT_LIST_PATH[@]}"; do
    checkout=${WT_LIST_PATH[index]}
    slot=${checkout#"$main/.worktrees/"}
    [[ $slot =~ ^slot-[0-9]+$ ]] || continue
    branch=${WT_LIST_BRANCH[index]}
    [[ -n $branch ]] || continue
    if ! wt_git "$checkout" merge-base --is-ancestor "$floor" HEAD; then
      old+=("$slot ($branch)")
    fi
  done
  if (( ${#old[@]} )); then
    fg_queue_unavailable "activate needs verified gate receipts (${floor:0:8}) in every occupied slot: ${old[*]}"
  fi
}
