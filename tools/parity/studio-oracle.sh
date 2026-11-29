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
# Any other error stops with a nonzero exit and no raw output.
#
# With --checks, the oracle answers Studio's lint or typecheck selection instead: check_select over
# the case's paths, as `ctl gate <rung> --changed` runs it, keeping the units that rung checks. A
# case with no path is the full run, `ctl gate <rung>` with no target. Each line is the status, then
# one tab-separated field per selected unit, the unit's CHECK_UNITS line as written:
#   units      the units the rung would check, maybe none
# A selection error stops with a nonzero exit and no raw output.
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

# The Rust caller starts us in its private scratch directory. Unlink both empty files
# before any producer can write to them, then reopen only our own descriptors.
[[ ${FASTGATE_ORACLE_HANDOFF:-} == "$PWD" ]] || exit 2
for capture in oracle-out oracle-err; do
  [[ -f $capture && ! -L $capture && ! -s $capture ]] || exit 2
done
exec {out_fd}<>oracle-out {log_fd}<>oracle-err
rm -- oracle-out oracle-err
capture_out=/proc/self/fd/$out_fd
capture_log=/proc/self/fd/$log_fd

# shellcheck source=/dev/null
source "${targets:-$CTL_ROOT/scripts/common/targets.sh}"

capture_blocks=1024

capture() (
  ulimit -f "$capture_blocks" || exit 125
  "$@"
) > "$capture_out" 2> "$capture_log"

read_capture() {
  local LC_ALL=C file=$1 raw=""
  # A NUL is not valid text. A full file cannot prove the writer completed its stream.
  if IFS= read -r -d '' raw < "$file"; then return 1; fi
  (( ${#raw} < capture_blocks * 1024 )) || return 1
  printf -v "$2" '%s' "$raw"
}

checked_capture() {
  read_capture "$capture_out" output && read_capture "$capture_log" log || exit 1
}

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
  local rc=0 status log output targets=()
  capture changed_test_targets "$1" || rc=$?
  checked_capture
  status=$(classify "$log" "$rc")
  if [[ $status == error ]]; then exit "$rc"; fi
  mapfile -t targets < "$capture_out"
  local IFS=' '
  printf '%s\t%s\n' "$status" "${targets[*]}"
}

if [[ $mode == repo ]]; then
  repo=${2:?$usage} ref=${3:?$usage}
  cd -- "$repo"
  run_case "$ref"
  changed_paths "$ref" > /dev/null 2>&1
  printf 'paths'; printf '\t%s' ${CHANGED_PATHS[@]+"${CHANGED_PATHS[@]}"}; printf '\n'
  exit 0
fi

# check_case — print the selected check units for one case. No path means the full run.
check_case() {
  local args=(--changed HEAD) index
  (( ${#ORACLE_PATHS[@]} )) || args=()
  check_select "$rung" ${args[@]+"${args[@]}"} || return $?
  for index in "${!CHECK_UNITS[@]}"; do
    check_unit_selected "$index" || continue
    check_unit "${CHECK_UNITS[$index]}" || return $?
    [[ -z $UNIT_ONLY || $UNIT_ONLY == "$rung" ]] || continue
    printf '%s\n' "${CHECK_UNITS[$index]}"
  done
}

run_checks() {
  local log output units=()
  capture check_case || exit $?
  checked_capture
  mapfile -t units < "$capture_out"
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
