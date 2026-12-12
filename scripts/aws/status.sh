#!/usr/bin/env bash
# aws/status.sh — `ctl aws status`: the server's id, age, time left, cost so far, and its plan. Changes nothing.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws status" "the benchmark server: age, time left, cost and plan" 'aws status [--dry-run] [-h]' \
"It asks AWS for the servers tagged project=$TAG, then the server for its plan. It changes nothing.

Options
  --dry-run     print every command and run none
  -h, --help    show this help"; }

while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --dry-run) DRY=1; shift ;;
    *) die "unknown argument $1; run ctl aws status -h" ;;
  esac
done
aws_setup
if (( ! DRY )); then
  rows=$(servers pending,running) || die "AWS did not answer, so whether a server runs is unknown"
  [[ -n $rows ]] || { say "no server tagged project=$TAG is running"; exit 0; }
fi
find_server
age=$(( $(date +%s) - $(date -d "$LAUNCHED" +%s) ))
clock() { printf '%dh %02dm' $(( $1 / 3600 )) $(( $1 % 3600 / 60 )); }
say "server     $INSTANCE ($INSTANCE_TYPE, $STATE)"
say "age        $(clock "$age")"
if [[ $LIMIT =~ ^[0-9]+$ ]]; then
  left=$(( LIMIT * 3600 - age ))
  if (( left > 0 )); then say "time left  $(clock "$left")"; else warn "time left  none: the $LIMIT hours are over and it still runs; run ctl aws down"; fi
else warn "time left  unknown: the server has no hours tag"; fi
say "cost       about \$$(awk -v s="$age" -v r="$HOURLY_USD" 'BEGIN { printf "%.2f", s / 3600 * r }') so far at the us-east-1 price, and the disk"
plan=$(value '(dry run)' "${SSH[@]}" 'if [ -f inputs/lab.sh ]; then bash inputs/lab.sh state; else echo "nothing pushed yet"; fi' 2>&1) || plan="unknown: $plan"
say "plan       $plan"
