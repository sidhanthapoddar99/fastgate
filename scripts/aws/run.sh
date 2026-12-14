#!/usr/bin/env bash
# aws/run.sh — `ctl aws run`: start one plan on the idle server, as a unit that outlives the ssh session.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws run" "start one benchmark plan" 'aws run <plan> [--name NAME] [--dry-run] [-h]' \
"<plan> is a name in scripts/bench/plans/ or in BENCH_PRIVATE_DIR's plans/, or a JSON file.

Options
$NAME_HELP
  --dry-run     print every command and run none
  -h, --help    show this help

It refuses while another plan, Cargo or fastgate runs there, because a timed run must be alone." \
"Next: ctl aws status shows the plan; ctl aws pull copies its results."; }

plan='' name=''
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --name) name="${2:-}"; shift 2 || die "--name needs a server" ;;
    --dry-run) DRY=1; shift ;;
    -*) die "unknown argument $1; run ctl aws run -h" ;;
    *) [[ -z $plan ]] || die "one plan at a time"; plan="$1"; shift ;;
  esac
done
[[ -n $plan ]] || die "which plan? run ctl aws run -h"
aws_setup
file=$(plan_file "$plan") || exit 1
python3 -I -c 'import json, sys; json.load(open(sys.argv[1]))' "$file" 2>/dev/null || die "$file is not JSON"
find_server "$name"
lab idle    # before the copy, so a refused plan does not replace the inputs of a running one
work="$SERVER_DIR/plan.json"
cp "$file" "$work"
send "$work"
id="$(date -u +%Y%m%dT%H%M%SZ)-$(basename "$file" .json | tr -c 'A-Za-z0-9.\n-' _)"
lab start "$id"
ok "started $id"
