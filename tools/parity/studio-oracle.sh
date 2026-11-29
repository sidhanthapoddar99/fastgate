#!/usr/bin/env bash
# studio-oracle.sh [--targets <file>] <studio checkout> <cases file>
# studio-oracle.sh --repo <studio checkout> <git repo> <ref>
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
set -euo pipefail

usage='usage: studio-oracle.sh [--targets <file>] <studio checkout> <cases file> | --repo <studio checkout> <git repo> <ref>'
mode=cases targets=""
if [[ ${1:-} == --targets ]]; then targets=${2:?$usage}; shift 2; fi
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

cases=${2:?$usage}
git() { echo 0000000; }
ORACLE_PATHS=()
changed_paths() {
  CHANGED_BASE=HEAD
  CHANGED_PATHS=(${ORACLE_PATHS[@]+"${ORACLE_PATHS[@]}"})
}
while IFS= read -r line || [[ -n $line ]]; do
  ORACLE_PATHS=()
  [[ -z $line ]] || IFS=$'\t' read -r -a ORACLE_PATHS <<< "$line"
  run_case HEAD
done < "$cases"
