#!/usr/bin/env bash
# aws/fleet.sh — `ctl aws fleet`: several servers side by side, each with its own list of plans and scripts,
# from launch to termination.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"
source "$CTL_ROOT/scripts/aws/_fleet.sh"

usage() { print_help "aws fleet" "run a file's plans on several servers at once" \
  'aws fleet <file> --commit REF [--to DIR] [--dry-run] [-h]' \
'<file> says which server takes which jobs, in order:
  {"servers": [
    {"name": "go", "hours": 3, "jobs": [
      {"plan": "prometheus"},
      {"script": "commits.py", "args": ["fresh", "--arms", "fastgate"]}]}]}
A plan is a file beside this one, or what ctl aws run takes. A script is a Python file at the top of
BENCH_PRIVATE_DIR; it gets a work folder as its first argument and leaves its results at the top of it or
one folder down.

Options
  --commit REF  the fastgate commit to measure
  --to DIR      where the results go  (default: LOGS_DIR/aws/fleet/<file>-<commit>); each server gets a
                folder there, with its log in fleet.log
  --dry-run     print every command and run none
  -h, --help    show this help

The first server builds fastgate and the others get a copy of it. A server pulls every 10 minutes and ends
as soon as its list is done and its results are here. A job or a server that fails stops no other.

The same command started again goes on: it finds its servers, waits for what runs, and starts only the jobs
with no finished run in --to. An interrupt leaves the servers running, and each still ends by itself after
its hours. To let it outlive your session: setsid -f ./ctl aws fleet <file> --commit REF > fleet.log 2>&1' \
"Exit 1 when a job or a server failed. ctl aws status shows every server and what it costs."; }

file='' commit='' to=''
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --commit) commit="${2:-}"; shift 2 || die "--commit needs a commit" ;;
    --to) to="${2:-}"; shift 2 || die "--to needs a folder" ;;
    --dry-run) DRY=1; dry=(--dry-run); shift ;;
    -*) die "unknown argument $1; run ctl aws fleet -h" ;;
    *) [[ -z $file ]] || die "one file at a time"; file="$1"; shift ;;
  esac
done
[[ -n $file && -n $commit ]] || die "a file and --commit are required; run ctl aws fleet -h"
file=$(realpath -e -- "$file" 2>/dev/null) || die "no such file"
aws_setup
SHA=$(git rev-parse --verify --quiet "$commit^{commit}") || die "no commit $commit"
LABEL=$(commit_label "$SHA") || exit 1
FLEET="${to:-$LOGS_DIR/aws/fleet/$(basename "$file" .json)-${SHA:0:8}}"
PROGRAM="$FLEET/program"

# Every job is checked before the first server costs money.
found=$(python3 -I "$here/fleet-file.py" "$file") || exit 1
JOBS=''
while IFS=$'\t' read -r name hours kind label words; do
  path=-
  if [[ $kind == plan ]]; then
    eval "plan=$words"                  # one word, quoted by the reader
    for path in "$(dirname "$file")/$plan" "$(dirname "$file")/${plan%.json}.json" ''; do [[ ! -f $path ]] || break; done
    [[ -n $path ]] || path=$(plan_file "$plan") || exit 1
    PYTHONDONTWRITEBYTECODE=1 python3 "$BENCH_DIR/runner.py" "$path" --check > /dev/null || die "$name: $path cannot run"
  else
    eval "script=($words)"
    [[ -n ${BENCH_PRIVATE_DIR:-} && -f $BENCH_PRIVATE_DIR/${script[0]} ]] || die "$name: BENCH_PRIVATE_DIR has no ${script[0]}"
  fi
  JOBS+="$name"$'\t'"$hours"$'\t'"$kind"$'\t'"$label"$'\t'"$words"$'\t'"$path"$'\n'
done <<< "$found"
jobs_of() { awk -F '\t' -v name="$1" '$1 == name' <<< "$JOBS"; }
left() {                # whether a job of server $1 has no finished run
  local kind label path OUT="$FLEET/$1"
  while IFS=$'\t' read -r _ _ kind label _ path; do
    finished "$kind" "$label" "$path" || return 0
  done < <(jobs_of "$1")
  return 1
}
mapfile -t names < <(cut -f 1 <<< "${JOBS%$'\n'}" | uniq)

mkdir -p "$PROGRAM"
exec 9> "$FLEET/lock"
flock -n 9 || die "this fleet runs already, with its results in $FLEET"
rm -f "$PROGRAM/tried"
BUILDER=''              # the first server with something to do; with a program from an earlier start, nobody waits
for name in "${names[@]}"; do ! left "$name" || { BUILDER="$name"; break; }; done

step "fastgate $LABEL on ${#names[@]} servers, results in $FLEET"
exec 4>&1
if (( DRY )); then
  for name in "${names[@]}"; do ( serve "$name" ); done
  exit 0
fi

# Each server's own process group, so an interrupt reaches the command that it waits for too.
set -m
declare -A server_of=()
for name in "${names[@]}"; do
  mkdir -p "$FLEET/$name"
  ( exec >> "$FLEET/$name/fleet.log" 2>&1 3>&2 < /dev/null; serve "$name" ) &
  server_of[$!]="$name"
done
interrupted() {
  trap '' INT TERM HUP
  local pid
  for pid in "${!server_of[@]}"; do kill -TERM -- "-$pid" 2>/dev/null || true; done
  wait || true
  die "interrupted. The servers go on and cost money until their hours are over: start this again, or ctl aws down --all"
}
trap interrupted INT TERM HUP
bad=()
for pid in "${!server_of[@]}"; do wait "$pid" || bad+=("${server_of[$pid]}"); done
trap - INT TERM HUP
(( ${#bad[@]} == 0 )) || die "not everything finished: ${bad[*]}. Each one's log is in $FLEET/<server>/fleet.log; start this again for the rest"
ok "every job is finished, and every server of this fleet is gone; the results are in $FLEET"
