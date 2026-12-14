#!/usr/bin/env bash
# aws/daily.sh — `ctl aws daily`: one server for one plan, from launch to termination.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"
here="$CTL_ROOT/scripts/aws"

usage() { print_help "aws daily" "up, push, run, pull and down in one go" \
  'aws daily --commit REF [--plan NAME] [--name NAME] [--hours N] [--to DIR] [--dry-run] [-h]' \
"Options
  --commit REF  the fastgate commit to measure
  --plan NAME   the plan to run  (default: daily)
  --name NAME   start the server beside others, under this name
  --hours N     the server's limit  (default: 4)
  --to DIR      where the results go  (default: LOGS_DIR/aws/results, and below it the server's name)
  --dry-run     print every command and run none
  -h, --help    show this help

It pulls every 10 minutes and ends the server when the plan is done, fails or runs out of time, and when
you interrupt it. When BENCH_PRIVATE_DIR has an after-daily.sh, it runs that on the finished results:
after-daily.sh <run folder> <commit> <version> <date>."; }

commit='' plan=daily hours=4 to='' name='' dry=()
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --commit) commit="${2:-}"; shift 2 || die "--commit needs a commit" ;;
    --plan) plan="${2:-}"; shift 2 || die "--plan needs a name" ;;
    --hours) hours="${2:-}"; shift 2 || die "--hours needs a number" ;;
    --to) to="${2:-}"; shift 2 || die "--to needs a folder" ;;
    --name) name="${2:-}"; shift 2 || die "--name needs a name"; check_name "$name" ;;
    --dry-run) DRY=1; dry=(--dry-run); shift ;;
    *) die "unknown argument $1; run ctl aws daily -h" ;;
  esac
done
[[ -n $commit ]] || die "--commit is required"
aws_setup
to="${to:-$LOGS_DIR/aws/results${name:+/$name}}"
sha=$(git rev-parse --verify --quiet "$commit^{commit}") || die "no commit $commit"
version=$(fastgate_version_at . "$sha" | tr -d '[:space:]')
plan_file "$plan" >/dev/null || exit 1

bash "$here/up.sh" --hours "$hours" ${name:+--name "$name"} "${dry[@]}"
# From here on the server is this run's own, so every way out ends it.
finish() { trap - EXIT; bash "$here/down.sh" --force --to "$to" "${mine[@]}" "${dry[@]}" || { err "check the server by hand: ctl aws status"; exit 1; }; }
mine=(${name:+--name "$name"})
trap finish EXIT
trap 'exit 130' INT TERM HUP
find_server "$name"
mine=(--name "$INSTANCE")    # by its id from here on, so a server that starts meanwhile changes nothing
bash "$here/push.sh" --commit "$sha" "${mine[@]}" "${dry[@]}"
bash "$here/run.sh" "$plan" "${mine[@]}" "${dry[@]}"

deadline=$(( $(date +%s) + hours * 3600 )) word='' last='' checked=0
while (( $(date +%s) < deadline )); do
  pull_results "$to" || true
  first=$(find "$to/${last:-none}" -name metrics.json 2>/dev/null | sort | head -n 1) || true
  if [[ -n $first ]] && (( ! checked )); then
    python3 -I "$BENCH_DIR/check-sample.py" "$(dirname "$first")" || warn "the first sample is flagged; read the check above"
    checked=1
  fi
  # Only an answer from the server ends the wait: a failed ssh is a network blip.
  if answer=$(value 'done dryrun' "${SSH[@]}" 'bash inputs/lab.sh state'); then read -r word last _ <<< "$answer"; fi
  [[ $word != done && $word != stopped ]] || break
  sleep "$(( POLL * 40 ))"
done
[[ $word == done ]] || die "the plan did not finish: ${word:-no answer}"
pull_results "$to" || die "the results are not all here"
finish
if [[ -n ${BENCH_PRIVATE_DIR:-} && -f $BENCH_PRIVATE_DIR/after-daily.sh ]]; then
  try bash "$BENCH_PRIVATE_DIR/after-daily.sh" "$to/$last" "$sha" "$version" "$(date -u +%F)"
fi
ok "done: fastgate $version, $to/$last"
