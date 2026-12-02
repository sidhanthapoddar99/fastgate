#!/usr/bin/env bash
# Studio selection through bounded pipes supervised by Rust.
# stdout starts with a trusted declaration catalog terminated by a double NUL.
# Tests then print target names, one per line. Checks print declared unit lines.
# Repository mode adds a NUL after the targets and one NUL-terminated record per changed path.
# A final NUL introduces the completion receipt and its count of selected records and paths.
set -euo pipefail

targets=""
if [[ ${1:-} == --targets ]]; then targets=${2:?}; shift 2; fi
mode=${1:?} studio=${2:?}
shift 2
CTL_ROOT=$(cd -- "$studio" && pwd -P)
export CTL_ROOT

valid_path() { [[ -n $1 && $1 != *[$'\r\n\t']* ]]; }

say() { printf 'say\t%s\n' "$*" >&2; }
warn() { printf 'warn\t%s\n' "$*" >&2; }
step() { printf 'step\t%s\n' "$*" >&2; }
err() { printf 'err\t%s\n' "$*" >&2; }
die() { printf 'die\t%s\n' "$*" >&2; exit 1; }

if [[ $mode != --batch-tests ]]; then
  # The last empty field proves that each input path arrived with its terminating NUL.
  mapfile -d '' -t ORACLE_PATHS
  last=$((${#ORACLE_PATHS[@]} - 1))
  (( last >= 0 )) && [[ -z ${ORACLE_PATHS[last]} ]] || exit 2
  ORACLE_PATHS=("${ORACLE_PATHS[@]:0:last}")
  for path in "${ORACLE_PATHS[@]}"; do valid_path "$path" || exit 2; done
  exec </dev/null
  # shellcheck source=/dev/null
  source "${targets:-$CTL_ROOT/scripts/common/targets.sh}" >&2
fi

complete() { printf '\0done %s\n' "$1"; }

select_checks() {
  local rung=$1 index selection count=0 args=(--changed HEAD)
  (( ${#ORACLE_PATHS[@]} )) || args=()
  check_select "$rung" "${args[@]}" >&2
  printf 'units\0'
  printf '%s\0' "${CHECK_UNITS[@]}"
  printf '\0'
  for index in "${!CHECK_UNITS[@]}"; do
    selection=0
    check_unit_selected "$index" >&2 || selection=$?
    case "$selection" in
      0) ;;
      1) continue ;;
      *) exit "$selection" ;;
    esac
    check_unit "${CHECK_UNITS[$index]}" >&2
    [[ -z $UNIT_ONLY || $UNIT_ONLY == "$rung" ]] || continue
    printf '%s\n' "${CHECK_UNITS[$index]}"
    (( count += 1 ))
  done
  complete "$count"
}

# Copy selected bytes while counting delimiters. Separate writes provide backpressure on
# the captured stream even when the count reader is ready first.
copy_selection() {
  perl -e '
    use strict;
    use warnings;
    open my $output, ">&=3" or die "selection output did not open";
    binmode $output;
    my $lines = 0;
    while (1) {
      my $read = sysread STDIN, my $bytes, 8192;
      defined $read or die "selection could not be read";
      last unless $read;
      print {$output} $bytes or die "selection could not be written";
      $lines += $bytes =~ tr/\n/\n/;
    }
    close $output or die "selection output did not close";
    print "$lines\n";
  '
}

test_catalog() {
  printf 'targets\0'
  printf '%s\0' "${DEFAULT_TEST_TARGETS[@]}" "${AFFECTED_TEST_TARGETS[@]}"
  printf '\0'
}

select_tests() {
  local ref=$1 rc=0 proof count
  test_catalog
  # Forward native stdout intact. Count its delimiters and separately prove the function returned.
  {
    proof=$(
      { ( changed_test_targets "$ref" 3>&- 4>&- && printf 'returned\n' >&4 ) |
          copy_selection; } 4>&1
    ) || rc=$?
  } 3>&1
  case "$rc" in
    0)
      [[ $proof == returned$'\n'* ]] || exit 2
      count=${proof#*$'\n'}
      ;;
    1) count=$proof ;; # Rust checks for Studio's intentional empty-run diagnostic.
    *) exit 2 ;;
  esac
  if [[ $mode == --repo ]]; then
    changed_paths "$ref" >&2
    printf '\0'
    local path
    for path in "${CHANGED_PATHS[@]}"; do printf '%s\0' "$path"; done
    count=$((count + ${#CHANGED_PATHS[@]}))
  fi
  complete "$count"
  exit "$rc"
}

stub_changes() {
  git() { echo 0000000; }
  require_tools() { :; }
  changed_paths() {
    CHANGED_BASE=HEAD
    CHANGED_PATHS=("${ORACLE_PATHS[@]}")
  }
}

if [[ $mode == --batch-tests ]]; then
  # shellcheck source=studio-oracle-batch.sh
  source "${BASH_SOURCE[0]%/*}/studio-oracle-batch.sh"
  exit
fi

if [[ $mode == --repo ]]; then
  cd -- "${1:?}"
  select_tests "${2:?}"
fi
stub_changes

case "$mode" in
  --checks)
    rung=${1:?}; shift
    [[ $rung == lint || $rung == typecheck ]] || exit 2
    select_checks "$rung"
    ;;
  --tests)
    select_tests HEAD
    ;;
  *) exit 2 ;;
esac
