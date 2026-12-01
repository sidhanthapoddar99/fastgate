#!/usr/bin/env bash
# Pre-queue gates take the CTL lock exclusively. Queue-capable slots need the shared fence.

fg_queue_activation_bounds() {
  printf '%s %s\n' \
    95f46ef7a26ad93ce4f6db18b2eb24a747ccfc6d \
    8ca4ccad4b8e22e13df7d03e60dcfccc2646fdad
}

fg_queue_slot_contains() {
  local checkout=$1 commit=$2 result
  if wt_git "$checkout" --git-dir=.git merge-base --is-ancestor "$commit" HEAD; then
    return 0
  else
    result=$?
  fi
  (( result == 1 )) || fg_queue_unavailable "cannot verify CTL history in $checkout"
  return 1
}

fg_queue_require_slots() {
  local root=$1 first_queue fence main index checkout branch slot
  local -a unfenced=()
  read -r first_queue fence < <(fg_queue_activation_bounds)
  [[ $(wt_git "$root" rev-parse --is-shallow-repository) == false ]] ||
    fg_queue_unavailable "activation needs complete Git history to check slot ancestry"
  wt_worktrees "$root" && (( ${#WT_LIST_PATH[@]} )) ||
    fg_queue_unavailable "cannot inspect worktree slots"
  main=${WT_LIST_PATH[0]}
  for index in "${!WT_LIST_PATH[@]}"; do
    checkout=${WT_LIST_PATH[index]}
    slot=${checkout#"$main/.worktrees/"}
    [[ $slot =~ ^slot-[0-9]+$ ]] || continue
    branch=${WT_LIST_BRANCH[index]:-detached}
    if fg_queue_slot_contains "$checkout" "$first_queue" && ! fg_queue_slot_contains "$checkout" "$fence"; then
      unfenced+=("$slot ($branch)")
    fi
  done
  if (( ${#unfenced[@]} )); then
    fg_queue_unavailable "activate needs the runtime fence (${fence:0:8}) in these queue-capable slots: ${unfenced[*]}"
  fi
}
