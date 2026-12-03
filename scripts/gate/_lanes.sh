#!/usr/bin/env bash
# Each lendable lane handles its work in a private child slice of the verified
# gate grant. A retired marker credits only a slice that proved empty.

fg_lane_retired() {
  local marker=$1
  ( umask 077; printf 'retired\n' > "$marker.new" ) &&
    mv -T -- "$marker.new" "$marker"
}

fg_lane_empty() {
  local path=$1 line
  [[ -r $path/cgroup.events ]] || return 1
  while IFS= read -r line; do
    [[ $line == 'populated 0' ]] && return 0
  done < "$path/cgroup.events"
  return 1
}

fg_lane_key() {
  local marker=$1 batch name
  batch=${marker%/*}
  batch=${batch##*/}
  batch=${batch#.gate-batch.}
  name=${marker##*/}
  name=${name%.retired}
  name=${name//-/}
  [[ $batch =~ ^[[:alnum:]]{8}$ && $name =~ ^(lint|typecheck|check|parity|gatequeue)$ ]] || return 1
  printf '%s%s\n' "$batch" "$name"
}

fg_lane_path() {
  local key current outer stem
  key=$(fg_lane_key "$1") || return 1
  current=$(fg_queue_cgroup) || return 1
  outer=${current%/*}
  stem=${outer##*/}
  [[ $current == *.scope && $outer == *.slice ]] || return 1
  printf '%s/%s-ladder%s.slice\n' "$outer" "${stem%.slice}" "$key"
}

fg_lane_run() {
  local marker=$1 slice unit path key status=0
  shift
  if [[ -z $marker ]]; then "$@"; return; fi
  key=$(fg_lane_key "$marker") || fg_queue_unavailable "invalid lane identity"
  path=$(fg_lane_path "$marker") ||
    fg_queue_unavailable "the lane must start inside the verified outer scope"
  slice=${path##*/}
  unit="ctl-ladder-$key.scope"
  FG_CTL_LANE_SCOPE="$path/$unit" systemd-run --user --scope --quiet --expand-environment=no \
    --slice="$slice" --unit="$unit" -- bash -ec '
      IFS= read -r current < /proc/self/cgroup
      [[ $current == "0::$FG_CTL_LANE_SCOPE" ]] || exit 3
      ( umask 077; : > "$1.entered" )
      shift
      exec "$@"
    ' bash "$marker" "$@" || status=$?
  [[ -f $marker.entered ]] ||
    fg_queue_unavailable "could not place the lane inside its verified child slice"
  if fg_lane_empty "/sys/fs/cgroup$path"; then
    fg_lane_retired "$marker" || warn "could not publish the retired lane's capacity"
  fi
  return "$status"
}
