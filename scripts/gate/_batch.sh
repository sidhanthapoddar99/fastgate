#!/usr/bin/env bash
# The parent collects each worker's wait status and replays intact output.
# A failed or interrupted worker cannot supply a successful result.
fg_batch_open() {
  mkdir -p -- "$CTL_ROOT/logs" || return 1
  FG_BATCH_DIR=$(mktemp -d -- "$CTL_ROOT/logs/.gate-batch.XXXXXXXX") || return 1
  declare -gA FG_BATCH_PID=()
  trap fg_batch_close EXIT
}

fg_batch_close() {
  local pid
  for pid in "${FG_BATCH_PID[@]}"; do wait "$pid" || true; done
  rm -rf -- "$FG_BATCH_DIR"
}

fg_batch_start() {
  local name=$1
  shift
  (
    started=$SECONDS
    code=0
    "$@" || code=$?
    printf '%s\n' "$(( SECONDS - started ))" > "$FG_BATCH_DIR/$name.seconds" || exit 1
    exit "$code"
  ) >"$FG_BATCH_DIR/$name.log" 2>&1 &
  FG_BATCH_PID[$name]=$!
}

fg_batch_collect() {
  local name=$1 quiet=${2:-0}
  FG_BATCH_RC=0
  wait "${FG_BATCH_PID[$name]}" || FG_BATCH_RC=$?
  unset 'FG_BATCH_PID[$name]'
  FG_BATCH_TOOK=?
  if [[ -f $FG_BATCH_DIR/$name.seconds ]]; then
    IFS= read -r FG_BATCH_TOOK < "$FG_BATCH_DIR/$name.seconds" || FG_BATCH_RC=1
  elif (( FG_BATCH_RC == 0 )); then
    FG_BATCH_RC=1
  fi
  if (( quiet )); then gate_report_capture "$FG_BATCH_DIR/$name.log" "$FG_BATCH_RC"
  else cat -- "$FG_BATCH_DIR/$name.log"; fi
}
