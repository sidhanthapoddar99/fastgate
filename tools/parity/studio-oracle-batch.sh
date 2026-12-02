#!/usr/bin/env bash
# Sourced by studio-oracle.sh for --batch-tests. Perl owns the FIFO readers and
# admits each selector only after opening its own fresh pair of pipes.

batch_go() {
  local go
  IFS= read -r -u "$ack_fd" go && [[ $go == go ]] || exit 2
}

batch_case() {
  local ordinal=$1 rc=0
  batch_go
  (
    exec {request_fd}<&- {ack_fd}<&-
    printf 'ready %s\n' "$ordinal" >&"$control_fd"
    changed_test_targets HEAD {control_fd}>&- && printf 'returned %s\n' "$ordinal" >&"$control_fd"
  ) > "$batch_dir/out-$ordinal" 2> "$batch_dir/err-$ordinal" || rc=$?
  printf 'done %s %s\n' "$ordinal" "$rc"
}

batch_select() {
  local ordinal supplied path end
  for ((ordinal = first; ordinal < first + count; ordinal++)); do
    IFS= read -r -d '' -u "$request_fd" supplied && [[ $supplied == "$ordinal" ]] || exit 2
    ORACLE_PATHS=()
    while :; do
      IFS= read -r -d '' -u "$request_fd" path || exit 2
      [[ -n $path ]] || break
      valid_path "$path" || exit 2
      ORACLE_PATHS+=("$path")
    done
    batch_case "$ordinal"
  done
  batch_go
  if IFS= read -r -d '' -u "$request_fd" end || [[ -n $end ]]; then exit 2; fi
}

batch_dir=$1 request_fd=$2 first=$3 count=$4
exec {ack_fd}<&0 {control_fd}>&1 </dev/null
IFS= read -r -d '' -u "$request_fd" declared && [[ $declared == "$count" ]] || exit 2
ORACLE_PATHS=()
batch_go
{
  printf 'ready 0\n' >&"$control_fd"
  # Source at shell level so Studio's top-level declarations remain global.
  # shellcheck source=/dev/null
  source "${targets:-$CTL_ROOT/scripts/common/targets.sh}" >&2 {control_fd}>&-
  test_catalog
} > "$batch_dir/out-0" 2> "$batch_dir/err-0" {request_fd}<&- {ack_fd}<&-
printf 'done 0 0\n'
stub_changes
batch_select
