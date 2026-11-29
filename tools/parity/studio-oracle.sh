#!/usr/bin/env bash
# One Studio selection case. Rust supervises the process and reads its two bounded pipes.
# stdout starts with a trusted declaration catalog terminated by a double NUL.
# Tests then print target names, one per line. Checks print declared unit lines.
# Repository mode adds a NUL after the targets and one NUL-terminated record per changed path.
set -euo pipefail

targets=""
if [[ ${1:-} == --targets ]]; then targets=${2:?}; shift 2; fi
mode=${1:?} studio=${2:?}
shift 2
CTL_ROOT=$(cd -- "$studio" && pwd -P)
export CTL_ROOT

say() { printf 'say\t%s\n' "$*" >&2; }
warn() { printf 'warn\t%s\n' "$*" >&2; }
step() { printf 'step\t%s\n' "$*" >&2; }
err() { printf 'err\t%s\n' "$*" >&2; }
die() { printf 'die\t%s\n' "$*" >&2; exit 1; }

# shellcheck source=/dev/null
source "${targets:-$CTL_ROOT/scripts/common/targets.sh}" >&2

select_checks() {
  local rung=$1 index args=(--changed HEAD)
  (( ${#ORACLE_PATHS[@]} )) || args=()
  check_select "$rung" "${args[@]}" >&2
  printf 'units\0'
  printf '%s\0' "${CHECK_UNITS[@]}"
  printf '\0'
  for index in "${!CHECK_UNITS[@]}"; do
    check_unit_selected "$index" >&2 || continue
    check_unit "${CHECK_UNITS[$index]}" >&2
    [[ -z $UNIT_ONLY || $UNIT_ONLY == "$rung" ]] || continue
    printf '%s\n' "${CHECK_UNITS[$index]}"
  done
}

select_tests() {
  local ref=$1 rc=0
  printf 'targets\0'
  printf '%s\0' "${DEFAULT_TEST_TARGETS[@]}" "${AFFECTED_TEST_TARGETS[@]}"
  printf '\0'
  ( changed_test_targets "$ref" ) || rc=$?
  if [[ $mode == --repo ]]; then
    changed_paths "$ref" >&2
    printf '\0'
    local path
    for path in "${CHANGED_PATHS[@]}"; do printf '%s\0' "$path"; done
  fi
  exit "$rc"
}

if [[ $mode == --repo ]]; then
  cd -- "${1:?}"
  select_tests "${2:?}"
fi

git() { echo 0000000; }
require_tools() { :; }
changed_paths() {
  CHANGED_BASE=HEAD
  CHANGED_PATHS=("${ORACLE_PATHS[@]}")
}

case "$mode" in
  --checks)
    rung=${1:?}; shift
    [[ $rung == lint || $rung == typecheck ]] || exit 2
    mapfile -d '' -t ORACLE_PATHS
    select_checks "$rung"
    ;;
  --tests)
    mapfile -d '' -t ORACLE_PATHS
    select_tests HEAD
    ;;
  *) exit 2 ;;
esac
