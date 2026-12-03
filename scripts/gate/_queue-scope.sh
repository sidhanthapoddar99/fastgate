#!/usr/bin/env bash
# A trusted, pinned queue launch must also prove the inner worker owns a hard, no-swap scope.

fg_queue_unit_claim() {
  local path=$1 info line field value group="" claim=""
  info=$(timeout 3s systemctl --user show --property=ControlGroup --property=Description -- "${path##*/}") ||
    return 1
  while IFS='=' read -r field value; do
    case "$field" in
      ControlGroup) group=$value ;;
      Description) claim=$value ;;
    esac
  done <<< "$info"
  [[ $group == "$path" && -n $claim ]] || return 1
  printf '%s\n' "$claim"
}

fg_queue_scope() {
  local id=$1 expected_bytes=$2 expected_threads=$3 current slice claim memory threads
  [[ ${FASTGATE_LEASE:-} == "$id" ]] || return 1
  memory="${FASTGATE_LEASE_MEMORY:-}" threads="${FASTGATE_LEASE_THREADS:-}"
  [[ $memory == "$expected_bytes" && $threads =~ ^[1-9][0-9]{0,3}$ ]] &&
    (( threads <= expected_threads )) || return 1
  current=$(fg_queue_cgroup) || return 1
  slice=${current%/*}
  [[ $current == *.scope && $slice == *.slice ]] || return 1
  claim=$(fg_queue_unit_claim "$current") || return 1
  [[ $claim == "fast-gate launch $id+"*.ack && $(fg_queue_unit_claim "$slice") == "$claim" ]] ||
    return 1
  fg_queue_limit_matches "$slice" "$memory" || return 1
  printf '%s\n%s\n%s\n%s\n' "$current" "$slice" "$memory" "$threads"
}

# Native command jobs enter their own target scopes beneath the queue job.
# Locate the ancestor from kernel membership, never from a supplied path.
fg_queue_payload_slice() {
  local id=$1 memory=$2 ancestor claim
  [[ $id =~ ^[A-Za-z0-9-]+$ && $memory =~ ^[1-9][0-9]{0,14}$ ]] || return 1
  ancestor=$(fg_queue_cgroup) || return 1
  while [[ -n $ancestor ]]; do
    if [[ $ancestor == *.slice ]] && fg_queue_limit_matches "$ancestor" "$memory"; then
      claim=$(fg_queue_unit_claim "$ancestor") || return 1
      if [[ $claim == "fast-gate launch $id+"*.ack ]]; then
        printf '%s\n' "$ancestor"
        return 0
      fi
    fi
    ancestor=${ancestor%/*}
  done
  return 1
}
