#!/usr/bin/env bash
# scripts/common/_container-logs.sh — keep each container's logs before compose recreates or removes
# it. SOURCE it after _lib.sh. references/18_logs.md owns the topic.
#
# Docker keeps a container's logs only as long as the container. `ctl up` recreates a service whose
# image or config changed, and `ctl down` and `ctl clean` remove the stack, and each deletes what the
# old containers wrote. container_logs_archive copies them first, one folder per run and one file per
# container, each line with Docker's timestamp:
#   $LOGS_DIR/containers/<UTC YYYYmmdd-HHMMSS>/<service>.log.gz   (-2, -3… after the stamp when
#                                                                  two runs share a second)
#   <service>-<n>.log.gz         a second or later replica
#   <service>-run-<id>.log.gz    a one-off `compose run` container that was kept
# A container archived before gives only the lines from its last archived one on, so a deploy that
# leaves postgres running does not copy its whole history again. .since/<container id> holds that
# line's timestamp, which Docker itself wrote. The read is inclusive, so a line can land in two
# archives, never in none. A run that finds nothing new leaves no folder.
#
# CONTAINER_LOGS_KEEP_DAYS (.env) deletes run folders older than that many days: empty is 60, and 0
# keeps every one. A value that is not a whole number deletes nothing, and ctl check names it.
#
# It never fails its caller. A deploy whose logs cannot be copied warns and goes on, because a missing
# log copy is no reason to stop a release; each warning names what was not kept.

CONTAINER_LOGS_KEEP_DEFAULT=60

# container_logs_keep_days — print the retention in days, or return 1 when the setting is no whole number.
container_logs_keep_days() {
  local days="${CONTAINER_LOGS_KEEP_DAYS:-}"
  [[ -n $days ]] || days=$CONTAINER_LOGS_KEEP_DEFAULT
  [[ $days =~ ^[0-9]{1,5}$ ]] || return 1
  printf '%s\n' "$((10#$days))"
}

# compose_project_name — the compose project of the base file, for a caller that has no model at hand.
compose_project_name() { dc config --format json 2>/dev/null | jq -r '.name // empty' 2>/dev/null; }

# container_logs_prune <root> — delete run folders older than the retention, and the .since marks of
# containers no archive touched in that time.
container_logs_prune() {
  local root="$1" days cutoff path name
  if ! days=$(container_logs_keep_days); then
    warn "CONTAINER_LOGS_KEEP_DAYS=$CONTAINER_LOGS_KEEP_DAYS is not a whole number of days, so no container log archive was deleted"
    return 0
  fi
  (( days > 0 )) || return 0
  cutoff=$(date -u -d "-$days days" +%Y%m%d-%H%M%S 2>/dev/null) || return 0
  for path in "$root"/*/; do
    [[ -d $path && ! -L ${path%/} ]] || continue
    name=$(basename -- "$path")
    [[ $name =~ ^[0-9]{8}-[0-9]{6}(-[0-9]+)?$ && ${name:0:15} < $cutoff ]] || continue
    rm -rf -- "${path%/}" || warn "could not delete the old container log archive ${path%/}"
  done
  [[ ! -d $root/.since ]] || find "$root/.since" -maxdepth 1 -type f -mtime +"$days" -delete 2>/dev/null || true
  return 0
}

# container_logs_archive <project> — copy the logs of every container of the compose project, running
# or stopped, to a new run folder under $LOGS_DIR/containers, then prune. Always returns 0.
container_logs_archive() {
  local -
  local project="${1:-}" n="" root dir stamp ids rows id service number oneoff name file since last kept=0
  local -a list=()
  set -o pipefail
  [[ -n $project ]] || { warn "container logs not archived: compose named no project"; return 0; }
  command -v gzip >/dev/null 2>&1 || { warn "container logs not archived: gzip is not installed"; return 0; }
  resolve_storage_dirs >/dev/null 2>&1 || { warn "container logs not archived: LOGS_DIR does not resolve"; return 0; }
  root="$LOGS_DIR/containers"
  if ! ids=$(docker container ls --all --quiet --no-trunc --filter "label=com.docker.compose.project=$project" 2>/dev/null); then
    warn "container logs not archived: docker could not list the containers of $project"
    return 0
  fi
  if [[ -n $ids ]]; then
    mapfile -t list <<< "$ids"
    if ! rows=$(docker container inspect --format '{{.Id}}{{"\t"}}{{index .Config.Labels "com.docker.compose.service"}}{{"\t"}}{{index .Config.Labels "com.docker.compose.container-number"}}{{"\t"}}{{index .Config.Labels "com.docker.compose.oneoff"}}' "${list[@]}" 2>/dev/null); then
      warn "container logs not archived: docker could not read the containers of $project"
      rows=""
    fi
    # Two runs in one second, such as ctl down then ctl up, each get a folder of their own.
    stamp=$(date -u +%Y%m%d-%H%M%S)
    dir="$root/$stamp"
    while [[ -e $dir ]]; do dir="$root/$stamp-$(( ${n:=1} + 1 ))"; n=$(( n + 1 )); done
    if [[ -n $rows ]] && ! mkdir -p -- "$dir" "$root/.since" 2>/dev/null; then
      warn "container logs not archived: could not create $dir"
      rows=""
    fi
    while IFS=$'\t' read -r id service number oneoff; do
      [[ $id =~ ^[0-9a-f]{12,64}$ && $service =~ ^[A-Za-z0-9._-]+$ ]] || continue
      name=$service
      if [[ $oneoff == True ]]; then name+="-run-${id:0:12}"
      elif [[ $number =~ ^[0-9]+$ && $number != 1 ]]; then name+="-$number"; fi
      file="$dir/$name.log.gz"
      since=""
      [[ ! -f $root/.since/$id ]] || since=$(<"$root/.since/$id") || since=""
      [[ $since =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z$ ]] || since=""
      if ! docker container logs --timestamps ${since:+--since "$since"} "$id" 2>&1 | gzip -c > "$file"; then
        rm -f -- "$file"
        warn "container logs of $name not archived: docker could not read them"
        continue
      fi
      # The newest line's timestamp is where the next archive starts; Docker wrote it, so a host clock
      # that differs from the daemon's cannot skip a line.
      last=$(gzip -cd -- "$file" 2>/dev/null | tail -n 1 | cut -d ' ' -f 1)
      if [[ -z $last ]]; then
        rm -f -- "$file"
        touch -- "$root/.since/$id" 2>/dev/null || true
        continue
      fi
      [[ ! $last =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z$ ]] || printf '%s\n' "$last" > "$root/.since/$id" || true
      kept=$(( kept + 1 ))
    done <<< "$rows"
    rmdir -- "$dir" 2>/dev/null || true   # nothing new from any container
    (( kept == 0 )) || say "container logs: $kept kept in ${dir#"$CTL_ROOT"/}"
  fi
  container_logs_prune "$root"
  return 0
}
