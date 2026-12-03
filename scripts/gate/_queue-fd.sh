# CTL leaves its locks in the owning wrapper and supervisor. An exec boundary
# can drop only the inherited copies whose open file descriptions still match.

fg_queue_fence_identity() {
  local pid=$1 fd=$2 link="/proc/$1/fd/$2" PATH=/usr/bin:/bin
  [[ $fd =~ ^[0-9]+$ && $fd -ge 3 && -L $link ]] || return 1
  awk '$1 == "lock:" && $3 == "FLOCK" { held=1 } END { exit !held }' "/proc/$pid/fdinfo/$fd" &&
    stat -Lc '%d:%i' -- "$link"
}

fg_queue_fence_copies() {
  local pid=$1 fd identity
  shift
  for fd; do
    [[ -n $fd ]] || continue
    identity=$(fg_queue_fence_identity "$pid" "$fd") || return 1
    printf '%s:%s\n' "$fd" "$identity"
  done
}

fg_queue_close_fence_copies() {
  local pid=$BASHPID copy fd identity
  local -a verified=()
  while IFS= read -r copy; do
    [[ -n $copy ]] || continue
    [[ $copy =~ ^([0-9]+):([0-9]+:[0-9]+)$ ]] || return 1
    fd=${BASH_REMATCH[1]} identity=${BASH_REMATCH[2]}
    # Some supervisors already drop these descriptors before launching the child.
    [[ -L /proc/$pid/fd/$fd ]] || continue
    [[ $(fg_queue_fence_identity "$pid" "$fd") == "$identity" ]] || return 1
    verified+=("$fd")
  done <<< "$1"
  for fd in "${verified[@]}"; do
    # Closing this process's reference preserves the parent's flock.
    exec {fd}>&- || return 1
  done
}
