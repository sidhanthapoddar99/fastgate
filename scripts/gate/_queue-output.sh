#!/usr/bin/env bash
# Follow the pin's masked capture while its exact receipt is still pending.

fg_queue_output_dir() {
  local home
  home=${FASTGATE_HOME:-${HOME:-${FG_QUEUE_STATE%/.local/state/fast-gate-dev}}/.fastgate}
  [[ $home == /* && "$home/" != */.cswap/* ]] || return 1
  home=$(realpath -e -- "$home") || return 1
  [[ "$home/" != */.cswap/* ]] || return 1
  printf '%s/queue/v1/output\n' "$home"
}

fg_queue_owned_output() {
  local output=$1 directory=$2 id=$3 canonical
  [[ $output == "$directory/$id+"*.log && ${output%/*} == "$directory" ]] &&
    fg_queue_file "$output" || return 1
  canonical=$(realpath -e -- "$output") || return 1
  [[ $canonical == "$output" ]]
}

fg_queue_open_output() {
  local output=$1
  exec {log_fd}<"$output" || return 1
  log_source="/proc/$BASHPID/fd/$log_fd"
  [[ -f $log_source && -O $log_source &&
     $(readlink -- "$log_source") == "$output" && $log_source -ef $output ]]
}

# The parent is the only writer of pin-exit. Exit promptly if it disappeared
# before publishing that marker.
fg_queue_following() {
  local parent=$1 session=$2 follower=$3 actual
  [[ ! -e $session/pin-exit ]] || return 1
  actual=$(awk '$1 == "PPid:" { print $2 }' "/proc/$follower/status" 2>/dev/null) || return 1
  [[ $actual == "$parent" ]]
}

fg_queue_find_output() {
  local session=$1 parent=$2 follower=$3 id=${1##*/} directory
  local -a candidates
  shopt -s nullglob
  while fg_queue_following "$parent" "$session" "$follower"; do
    if directory=$(fg_queue_output_dir 2>/dev/null); then
      candidates=("$directory/$id+"*.log)
      if (( ${#candidates[@]} == 1 )) && fg_queue_owned_output "${candidates[0]}" "$directory" "$id"; then
        printf '%s\n' "${candidates[0]}"
        return 0
      fi
    fi
    sleep .1
  done
  return 1
}

fg_queue_follow_log() {
  local session=$1 parent=$2 follower=$BASHPID output inode bytes offset=0 log_fd log_source
  # The foreground wrapper, pin and pending record own liveness. A follower
  # never keeps the caller's locks alive after it exits.
  exec {mode_fd}>&-
  exec {FG_QUEUE_HEAVY_FD}>&-
  exec {GATE_LOCK_FD}>&-
  if [[ -v GATE_CHECKOUT_FD ]]; then exec {GATE_CHECKOUT_FD}>&-; fi
  output=$(fg_queue_find_output "$session" "$parent" "$follower") || return 0
  fg_queue_open_output "$output" || return 1
  inode=$(stat -Lc '%d:%i' -- "$log_source") || return 1
  say "· gate queue log: $output" >&2
  while :; do
    bytes=$(stat -Lc '%s' -- "$log_source") || return 1
    (( bytes >= offset )) || return 1
    if (( bytes > offset )); then
      dd if="$log_source" iflag=skip_bytes,count_bytes bs=64K skip="$offset" count="$(( bytes - offset ))" status=none ||
        return 1
      offset=$bytes
      printf '%s %s\n' "$inode" "$offset" > "$session/.streamed"
      mv -T -- "$session/.streamed" "$session/streamed"
    fi
    # The receipt relay reads anything appended after our last sample.
    fg_queue_following "$parent" "$session" "$follower" || return 0
    sleep .1
  done
}

fg_queue_relay_log() {
  local receipt=$1 id=$2 output directory inode offset size log_fd log_source marker="${1%/*}/streamed"
  output=$(jq -er '.exec.output // empty' "$receipt") || return 1
  directory=$(fg_queue_output_dir) || return 1
  fg_queue_owned_output "$output" "$directory" "$id" || return 1
  fg_queue_open_output "$output" || return 1
  if [[ ! -e $marker && ! -L $marker ]]; then cat <&"$log_fd"; return; fi
  fg_queue_file "$marker" && read -r inode offset < "$marker" || return 1
  [[ $inode == "$(stat -Lc '%d:%i' -- "$log_source")" && $offset =~ ^[0-9]+$ ]] || return 1
  size=$(stat -Lc '%s' -- "$log_source") || return 1
  (( offset <= size )) || return 1
  tail -c "+$(( offset + 1 ))" <&"$log_fd"
}
