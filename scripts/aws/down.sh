#!/usr/bin/env bash
# aws/down.sh — `ctl aws down`: copy the results, end the server, and prove that it and its disk are gone.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws down" "pull the results and end the server" 'aws down [INSTANCE] [--to DIR] [--force] [--dry-run] [-h]' \
"Options
  INSTANCE      the server's id, needed only when several are tagged
  --to DIR      where the results go  (default: LOGS_DIR/aws/results)
  --force       end it even when a plan still runs or the results could not all be copied
  --dry-run     print every command and run none
  -h, --help    show this help

It ends only a server that carries the tag project=$TAG, and exits 1 unless AWS confirms that the
server is terminated and its volume no longer exists."; }

to='' id='' force=0
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --to) to="${2:-}"; shift 2 || die "--to needs a folder" ;;
    --force) force=1; shift ;;
    --dry-run) DRY=1; shift ;;
    i-*) [[ -z $id ]] || die "one server at a time"; id="$1"; shift ;;
    *) die "unknown argument $1; run ctl aws down -h" ;;
  esac
done
aws_setup
find_server "$id"
stop_unless_forced() { (( force )) || die "not ended: $1; --force ends it anyway"; warn "$1; going on, because of --force"; }
lab idle || stop_unless_forced "a job still runs there, or the server did not answer"
pull_results "${to:-$LOGS_DIR/aws/results}" || stop_unless_forced "the results are not all here"
terminate_server || die "the end of $INSTANCE is not proved: look at it by hand"
