#!/usr/bin/env bash
# aws/pull.sh — `ctl aws pull`: copy the results of every run on the server to this machine.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws pull" "copy every run's results here" 'aws pull [--name NAME] [--to DIR] [--dry-run] [-h]' \
"Options
$NAME_HELP
  --to DIR      where to  (default: LOGS_DIR/aws/results, and below it a named server's name);
                each run gets its own folder
  --dry-run     print every command and run none
  -h, --help    show this help

A running plan goes on, and a later pull adds what is new." \
"Then: python3 -I scripts/bench/summarise.py --results <run>/results --plan <run>/plan.json"; }

to='' name=''
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --to) to="${2:-}"; shift 2 || die "--to needs a folder" ;;
    --name) name="${2:-}"; shift 2 || die "--name needs a server" ;;
    --dry-run) DRY=1; shift ;;
    *) die "unknown argument $1; run ctl aws pull -h" ;;
  esac
done
aws_setup
find_server "$name"
pull_results "$(results_dir "$to")" || die "the results are not all here"
lab state
