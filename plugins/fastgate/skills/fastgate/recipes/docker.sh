#!/bin/sh
# The parts of the Docker and Compose recipes that one docker command cannot do. A label finds the
# containers, because it holds the resource's own ID, which no other container has.
#   images <compose flags...>            the ID of each image a stack uses, on one line, for `identity`
#   export <label> <port> <NAME=text...> pass each NAME to the test, with %p as the host's port
#   killed <label>                       say so when a container was killed for memory
#   remove <label>                       the same, then remove the containers and their unnamed volumes
#   removed <label>                      fail while a container, network or volume is left
set -eu

fail() { echo "docker.sh: $*" >&2; exit 1; }

images() {
  # Apart from `sort`, because a pipe would hide that Compose failed.
  names=$(docker compose "$@" config --images)
  names=$(printf '%s\n' "$names" | sort -u)
  [ -n "$names" ] || fail "the stack names no image"
  # shellcheck disable=SC2086 # one word for each image
  ids=$(docker image inspect --format '{{.Id}}' $names)
  # shellcheck disable=SC2086 # one line for all of them
  echo $ids
}

export_port() {
  label=$1 port=$2; shift 2
  found=$(docker ps -q --no-trunc --filter "label=$label")
  # Only one container of a stack publishes the port. The others print nothing.
  host=
  for id in $found; do
    at=$(docker port "$id" "$port" 2> /dev/null | grep '^127\.0\.0\.1:') || continue
    [ -z "$host" ] || fail "two containers publish port $port"
    host=${at##*:}
  done
  [ -n "$host" ] || fail "no container publishes port $port on 127.0.0.1"
  for pair in "$@"; do
    text=${pair#*=}
    case $text in *%p*) text=${text%%%p*}$host${text#*%p} ;; esac
    printf '%s=%s\n' "${pair%%=*}" "$text"
  done > "$FASTGATE_ENV"
}

# Whether the kernel killed a process of container $1 for memory, whose first process is $2 here. Its
# count is there at once, and Docker's own answer only a moment later. The count is read on this
# machine when Docker runs on it, which the container's ID in the path proves, or in the container.
kernel_killed() {
  at=
  { read -r at < "/proc/$2/cgroup"; } 2> /dev/null || :
  events=
  case $at in
    0::*"$1"*)
      below=${at##*"$1"}; at=${at#0::}; at=${at%"$below"}${below%%/*}
      events=$(cat "/sys/fs/cgroup$at/memory.events" 2> /dev/null) || :
      ;;
  esac
  [ -n "$events" ] || events=$(docker exec "$1" cat /sys/fs/cgroup/memory.events 2> /dev/null) || return 1
  case $events in *"oom_kill 0"*) return 1 ;; *"oom_kill "[1-9]*) return 0 ;; esac
  return 1
}

# Whether Docker saw the kernel kill for memory in container $1, made at $2. It answers up to a time
# that is not over yet, so that what happened just now is in it.
saw_kill() {
  [ -n "$(docker events --since "$2" --until $(($(date +%s) + 1)) --filter "container=$1" \
    --filter event=oom --format '{{.Action}}' 2> /dev/null)" ]
}

# Whether one of these containers had a process killed for memory. Docker keeps the answer for one
# that no longer runs. Both start anew when Docker restarts a container, so only then its events are
# asked: a restart alone can have another cause.
any_killed() {
  states=$(docker inspect --format '{{.State.OOMKilled}} {{.State.Pid}} {{.Id}} {{.RestartCount}} {{.Created}}' "$@" 2> /dev/null) || :
  while read -r known pid id restarts made; do
    [ "$known" != true ] || return 0
    [ "${pid:-0}" = 0 ] || ! kernel_killed "$id" "$pid" || return 0
    [ "${restarts:-0}" = 0 ] || ! saw_kill "$id" "$made" || return 0
  done <<STATES
$states
STATES
  return 1
}

# fastgate looks for these words, and then names the resource and its `memory` key. It never fails,
# because the steps after it must still remove the containers.
killed() {
  found=$(docker ps -aq --no-trunc --filter "label=$1" 2> /dev/null) || :
  # shellcheck disable=SC2086 # one word for each container
  [ -z "$found" ] || ! any_killed $found || echo "docker.sh: a container was killed for memory"
}

remove() {
  killed "$1"
  tries=0
  while :; do
    # Stopped and never started containers count too.
    found=$(docker ps -aq --no-trunc --filter "label=$1")
    [ -n "$found" ] || return 0
    [ "$tries" -lt 50 ] || fail "Docker did not remove $found"
    # shellcheck disable=SC2086 # one word for each container
    docker rm -f -v $found > /dev/null || :
    # Docker refuses while it removes the container by itself, which ends within moments.
    tries=$((tries+1)); [ "$tries" -eq 1 ] || sleep 0.1
  done
}

removed() {
  # One at a time, because a failed query must stop the script and not read as nothing left.
  containers=$(docker ps -aq --filter "label=$1")
  networks=$(docker network ls -q --filter "label=$1")
  volumes=$(docker volume ls -q --filter "label=$1")
  [ -z "$containers$networks$volumes" ] || fail "these are left: $containers $networks $volumes"
}

verb=${1:?a verb}; shift
case $verb in
  images|killed|remove|removed) "$verb" "$@" ;;
  export) export_port "$@" ;;
  *) fail "unknown verb $verb" ;;
esac
