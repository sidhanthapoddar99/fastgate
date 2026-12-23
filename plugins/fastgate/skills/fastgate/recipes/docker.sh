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

# fastgate looks for these words, and then names the resource and its `memory` key. It never fails,
# because the steps after it must still remove the containers.
killed() {
  # shellcheck disable=SC2046 # one word for each container
  case $(docker inspect --format '{{.State.OOMKilled}}' \
    $(docker ps -aq --no-trunc --filter "label=$1") 2> /dev/null) in
    *true*) echo "docker.sh: a container was killed for memory" ;;
  esac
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
