#!/usr/bin/env bash
# aws/stop.sh — `ctl aws stop`: end the plan on the server and everything it started. The server stays.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws stop" "end the running plan and everything it started" 'aws stop [--dry-run] [-h]' \
"Options
  --dry-run     print every command and run none
  -h, --help    show this help

The server goes on and costs money; ctl aws down ends it. The samples that finished stay there." \
"Next: ctl aws run <plan>, or ctl aws down."; }

while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --dry-run) DRY=1; shift ;;
    *) die "unknown argument $1; run ctl aws stop -h" ;;
  esac
done
aws_setup
find_server
send "$BENCH_DIR/lab.sh"    # the one there may be older than this command
lab stop || die "something of the plan still runs there"
lab state
