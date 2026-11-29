#!/usr/bin/env bash
# studio-oracle.sh [--targets <file>] <studio checkout> <cases file>
# studio-oracle.sh --repo <studio checkout> <git repo> <ref>
# studio-oracle.sh --checks <lint|typecheck> <studio checkout> <cases file>
# Studio's own test selection, as the oracle the parity harness compares fast-gate against.
#
# It sources the checkout's real scripts/common/targets.sh, so the answers are Studio's own code, or
# with --targets a changed copy of it, which proves a case depends on the arm the copy lacks. It
# does not source scripts/common/_lib.sh, because that reads .env. The stubs replace what _lib.sh
# would give: say, warn, step and die, and a changed_paths that reads the current case instead of
# git. git itself is shadowed by a function, because the only git call left in the selection prints
# a short commit name for a log line.
#
# With --repo, nothing is stubbed but the log helpers: Studio's real changed_paths runs in <git repo>
# against <ref>, and the oracle prints one case line as below, then a line `paths`, a tab and the
# changed paths separated by tabs.
#
# The cases file holds one case per line, its paths separated by tabs. For each case the oracle
# prints one line: a status, a tab, and the selected targets separated by spaces. The statuses:
#   selected   the rules chose targets
#   unowned    a path had no owner rule, so every default suite runs
#   noreach    the change reached no suite, so every default suite runs
#   docs       only documentation changed: no suite
#   empty      no path: Studio refuses, nothing ran
#   error      the selection failed in another way; the line holds its message
#
# With --checks, the oracle answers Studio's lint or typecheck selection instead: check_select over
# the case's paths, as `ctl gate <rung> --changed` runs it, keeping the units that rung checks. A
# case with no path is the full run, `ctl gate <rung>` with no target. Each line is the status, then
# one tab-separated field per selected unit, the unit's CHECK_UNITS line as written:
#   units      the units the rung would check, maybe none
#   error      the selection failed; the second field holds its message
set -euo pipefail

usage='usage: studio-oracle.sh [--targets <file>] <studio checkout> <cases file> | --repo <studio checkout> <git repo> <ref> | --checks <lint|typecheck> <studio checkout> <cases file>'
mode=cases targets="" rung=""
if [[ ${1:-} == --targets ]]; then targets=${2:?$usage}; shift 2; fi
if [[ ${1:-} == --checks ]]; then mode=checks rung=${2:?$usage}; shift 2; fi
[[ -z $rung || $rung == lint || $rung == typecheck ]] || { echo "$usage" >&2; exit 2; }
if [[ ${1:-} == --repo ]]; then mode=repo; shift; fi
studio=${1:?$usage}
CTL_ROOT=$(cd -- "$studio" && pwd -P)
export CTL_ROOT

say() { printf 'say\t%s\n' "$*" >&2; }
warn() { printf 'warn\t%s\n' "$*" >&2; }
step() { printf 'step\t%s\n' "$*" >&2; }
err() { printf 'err\t%s\n' "$*" >&2; }
die() { printf 'die\t%s\n' "$*" >&2; exit 1; }

# shellcheck source=/dev/null
source "${targets:-$CTL_ROOT/scripts/common/targets.sh}"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# classify <log> <rc> — the status of the case just run, from the markers its log holds. Bash
# matching only, because the exhaustive check runs this thousands of times.
classify() {
  local log=$1 rc=$2 nl=$'\n'
  log="$nl$log"
  if (( rc != 0 )); then
    if [[ $log == *"${nl}die"$'\t'"no Studio source differs"* ]]; then echo empty; else echo error; fi
  elif [[ $log == *"${nl}warn"$'\t'*" has no owner rule"* ]]; then echo unowned
  elif [[ $log == *"${nl}warn"$'\t'"the change reaches no suite"* ]]; then echo noreach
  elif [[ $log == *"${nl}say"$'\t'"  suites: none"* ]]; then echo docs
  else echo selected
  fi
}

# run_case <ref> — run Studio's selection once and print its case line.
run_case() {
  local rc=0 status log targets=()
  ( changed_test_targets "$1" > "$work/out" 2> "$work/log" ) || rc=$?
  log=$(< "$work/log")
  status=$(classify "$log" "$rc")
  if [[ $status == error ]]; then
    printf 'error\t%s\n' "${log//[$'\n\t']/ }"
  else
    mapfile -t targets < "$work/out"
    local IFS=' '
    printf '%s\t%s\n' "$status" "${targets[*]}"
  fi
}

if [[ $mode == repo ]]; then
  repo=${2:?$usage} ref=${3:?$usage}
  cd -- "$repo"
  run_case "$ref"
  changed_paths "$ref" 2> /dev/null
  printf 'paths'; printf '\t%s' ${CHANGED_PATHS[@]+"${CHANGED_PATHS[@]}"}; printf '\n'
  exit 0
fi

# run_checks — run Studio's check selection for the current case and print its line. A case with
# no path is the full run.
run_checks() {
  local rc=0 log args=(--changed HEAD)
  (( ${#ORACLE_PATHS[@]} )) || args=()
  (
    check_select "$rung" ${args[@]+"${args[@]}"} || exit 1
    local index
    for index in "${!CHECK_UNITS[@]}"; do
      check_unit_selected "$index" || continue
      check_unit "${CHECK_UNITS[$index]}"
      [[ -z $UNIT_ONLY || $UNIT_ONLY == "$rung" ]] || continue
      printf '%s\n' "${CHECK_UNITS[$index]}"
    done
  ) > "$work/out" 2> "$work/log" || rc=$?
  if (( rc != 0 )); then
    log=$(< "$work/log")
    printf 'error\t%s\n' "${log//[$'\n\t']/ }"
    return
  fi
  local units=()
  mapfile -t units < "$work/out"
  printf 'units'; printf '\t%s' ${units[@]+"${units[@]}"}; printf '\n'
}

cases=${2:?$usage}
git() { echo 0000000; }
# check_select asks _lib.sh's require_tools for the rung's tools; the oracle runs none.
require_tools() { :; }
ORACLE_PATHS=()
changed_paths() {
  CHANGED_BASE=HEAD
  CHANGED_PATHS=(${ORACLE_PATHS[@]+"${ORACLE_PATHS[@]}"})
}
while IFS= read -r line || [[ -n $line ]]; do
  ORACLE_PATHS=()
  [[ -z $line ]] || IFS=$'\t' read -r -a ORACLE_PATHS <<< "$line"
  if [[ $mode == checks ]]; then run_checks; else run_case HEAD; fi
done < "$cases"
