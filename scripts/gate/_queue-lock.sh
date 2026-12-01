#!/usr/bin/env bash
# Give both current CTL and older, plain flock writers precedence over new readers.

fg_queue_lock_key() {
  local identity major minor inode
  identity=$(stat -Lc '%Hd %Ld %i' -- "$1") || return 1
  read -r major minor inode <<< "$identity"
  printf '%02x:%02x:%s\n' "$major" "$minor" "$inode"
}

fg_queue_writer_pending() {
  local pending
  pending=$(awk -v key="$1" '
    $2 == "->" && $3 == "FLOCK" && $5 == "WRITE" && $7 == key { waiting = 1 }
    END { print waiting + 0 }' /proc/locks) ||
    fg_queue_unavailable "cannot read kernel lock waiters"
  [[ $pending == 1 ]]
}

fg_queue_shared_lock() {
  local fd=$1 name=$2 path=$3 key rc reported=0
  key=$(fg_queue_lock_key "/proc/self/fd/$fd") ||
    fg_queue_unavailable "cannot identify $name"
  while :; do
    if ! fg_queue_writer_pending "$key"; then
      rc=0
      flock -n -s -E 42 "$fd" || rc=$?
      if (( rc == 0 )); then
        # A writer can begin waiting between the observation and the acquisition.
        if ! fg_queue_writer_pending "$key"; then return; fi
        flock -u "$fd" || fg_queue_unavailable "cannot release $name for its writer"
      elif (( rc != 42 )); then
        fg_queue_unavailable "cannot take $name ($path)"
      fi
    fi
    if (( ! reported )); then
      say "· gate queue: waiting for $name ($path)" >&2
      reported=1
    fi
    sleep .05
  done
}
