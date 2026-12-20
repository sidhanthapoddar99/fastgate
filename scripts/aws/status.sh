#!/usr/bin/env bash
# aws/status.sh — `ctl aws status`: the server's id, age, time left, cost so far, and its plan. Changes nothing.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws status" "the benchmark servers: age, time left, cost and plan" 'aws status [--name NAME] [--dry-run] [-h]' \
"It asks AWS for the servers tagged project=$TAG, then each server for its plan. It changes nothing.

Options
  --name NAME   only this server, by its name or its id; without it, every server and the sum of their costs
  --dry-run     print every command and run none
  -h, --help    show this help"; }

name=''
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --name) name="${2:-}"; shift 2 || die "--name needs a server" ;;
    --dry-run) DRY=1; shift ;;
    *) die "unknown argument $1; run ctl aws status -h" ;;
  esac
done
aws_setup

show_server() {         # the loaded one
  local age left plan
  age=$(age)
  say "server     ${NAME:+$NAME, }$INSTANCE ($INSTANCE_TYPE, $STATE)"
  say "age        $(clock "$age")"
  if [[ $LIMIT =~ ^[0-9]+$ ]]; then
    left=$(( LIMIT * 3600 - age ))
    if (( left > 0 )); then say "time left  $(clock "$left")"; else warn "time left  none: the $LIMIT hours are over and it still runs; run ctl aws down"; fi
  else warn "time left  unknown: the server has no hours tag"; fi
  say "cost       about $(cost_of "$age") so far at the us-east-1 price, and the disk"
  plan=$(value '(dry run)' "${SSH[@]}" 'if [ -f inputs/lab.sh ]; then bash inputs/lab.sh state; else echo "nothing pushed yet"; fi' 2>&1) || plan="unknown: $plan"
  say "plan       $plan"
}

if (( DRY )); then find_server "$name"; show_server; exit 0; fi
rows=$(servers pending,running "$name") || die "AWS did not answer, so whether a server runs is unknown"
[[ -n $rows ]] || { say "no server tagged project=$TAG is running${name:+ as $name}"; exit 0; }
# Each server's cost at its own type's price, so a bigger server is never counted at the smaller price.
total=0 count=0 unpriced=0
while IFS= read -r row; do
  (( count == 0 )) || hr
  load_server "$row"
  show_server
  count=$(( count + 1 ))
  if [[ -n $HOURLY_USD ]]; then
    total=$(awk -v t="$total" -v s="$(age)" -v r="$HOURLY_USD" 'BEGIN { printf "%.6f", t + s / 3600 * r }')
  else unpriced=$(( unpriced + 1 )); fi
done <<< "$rows"
if (( count > 1 )); then
  hr
  unknown=''
  (( unpriced == 0 )) || unknown=" for those with a price ($unpriced have none here)"
  say "together   $count servers, about $(usd "$total") so far$unknown, and their disks"
fi
