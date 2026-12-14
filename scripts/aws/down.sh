#!/usr/bin/env bash
# aws/down.sh — `ctl aws down`: copy the results, end the server, and prove that it and its disk are gone. With
# --all it does so for every tagged server, one after another.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws down" "pull the results and end the server" 'aws down [--name NAME | --all] [--to DIR] [--force] [--dry-run] [-h]' \
"Options
$NAME_HELP
  --all         every tagged server, one after another. One that is kept does not stop the others
  --to DIR      where the results go  (default: LOGS_DIR/aws/results, and below it a named server's name).
                With --all each server gets a folder of its own there
  --force       end it even when a plan still runs or the results could not all be copied
  --dry-run     print every command and run none
  -h, --help    show this help

It ends only servers that carry the tag project=$TAG, and exits 1 unless AWS confirms that each
server is terminated and its volume no longer exists."; }

to='' name='' force=0 all=0
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --to) to="${2:-}"; shift 2 || die "--to needs a folder" ;;
    --force) force=1; shift ;;
    --all) all=1; shift ;;
    --name) name="${2:-}"; shift 2 || die "--name needs a server" ;;
    --dry-run) DRY=1; shift ;;
    i-*) [[ -z $name ]] || die "one server at a time"; name="$1"; shift ;;
    *) die "unknown argument $1; run ctl aws down -h" ;;
  esac
done
(( ! all )) || [[ -z $name ]] || die "--all or one server, not both"
aws_setup

if (( all )); then
  rows=$(servers pending,running) || die "AWS did not answer, so nothing was ended"
  (( DRY )) && rows=$'i-dryrun\trunning\t-\t-\t-\t-\t-'
  [[ -n $rows ]] || { say "no server tagged project=$TAG is running"; exit 0; }
  more=(); (( ! force )) || more+=(--force); (( ! DRY )) || more+=(--dry-run)
  kept=()
  while IFS=$'\t' read -r id _ _ _ _ _ called; do
    [[ $called != - ]] || called="$id"
    bash "$CTL_ROOT/scripts/aws/down.sh" --name "$id" --to "${to:-$LOGS_DIR/aws/results}/$called" "${more[@]}" < /dev/null || kept+=("$called")
  done <<< "$rows"
  (( ${#kept[@]} == 0 )) || die "not ended, or not proved: ${kept[*]}; the reason is above"
  left=$(servers pending,running,stopping,stopped,shutting-down) || die "AWS did not say whether a server is left"
  [[ -z $left ]] || { name_servers "$left" >&2; die "these servers came up meanwhile or are not gone"; }
  ok "every server tagged project=$TAG is gone, and its disk"
  exit 0
fi
find_server "$name"
stop_unless_forced() { (( force )) || die "not ended: $1; --force ends it anyway"; warn "$1; going on, because of --force"; }
lab idle || stop_unless_forced "a job still runs there, or the server did not answer"
pull_results "$(results_dir "$to")" || stop_unless_forced "the results are not all here"
terminate_server || die "the end of $INSTANCE is not proved: look at it by hand"
