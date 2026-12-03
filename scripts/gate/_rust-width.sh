#!/usr/bin/env bash
# Divide the verified grant in both dimensions. A release may contribute memory
# without adding a case slot, or a CPU slot that the remaining memory cannot fund.

fg_rust_width_plan() {
  local ladder=${FG_CTL_LADDER_DIR:-} width=${FG_CTL_LADDER_THREADS:-}
  [[ $ladder == "$CTL_ROOT/logs/.gate-batch."* && -d $ladder &&
     -O $ladder && ! -L $ladder && $width =~ ^[1-9][0-9]{0,4}$ ]] || return 1
  local static=$(( width / 8 )) room peers=2 plan
  (( static >= 1 )) || static=1
  (( width == FG_GATE_THREADS + static + 1 && width <= FASTGATE_LEASE_THREADS )) || return 1
  room=$(( FG_GATE_MEMORY + static * TEST_JOB_MIB + 512 ))
  (( room + TEST_JOB_MIB <= FASTGATE_LEASE_MEMORY / 1048576 )) || return 1
  (( PARITY_LANE_THREADS == 0 )) || peers=$(( peers + 1 ))
  (( WRAPPER_LANE_MEMORY == 0 )) || peers=$(( peers + 1 ))
  plan="$FG_BATCH_DIR/rust-width"
  FG_RUST_MAX=$(fg_rust_width "$width" "$room") || return 1
  (
    umask 077
    exec > "$plan.new" || exit 1
    printf '2\n%s %s %s %s\n' "$width" "$room" "$(( TEST_JOB_MIB - 512 ))" "$peers" || exit 1
    fg_rust_plan_row "$static" "$(( static * TEST_JOB_MIB ))" "$ladder/static.retired" \
      "$ladder/lint.retired" "$ladder/typecheck.retired" || exit 1
    fg_rust_plan_row 1 512 "$ladder/check.retired" "$ladder/check.retired" || exit 1
    if (( PARITY_LANE_THREADS > 0 )); then
      fg_rust_plan_row "$PARITY_LANE_THREADS" "$PARITY_LANE_MEMORY" \
        "$FG_BATCH_DIR/parity.retired" "$FG_BATCH_DIR/parity.retired" || exit 1
    fi
    if (( WRAPPER_LANE_MEMORY > 0 )); then
      fg_rust_plan_row 1 "$WRAPPER_LANE_MEMORY" "$FG_BATCH_DIR/gate-queue.retired" \
        "$FG_BATCH_DIR/gate-queue.retired" || exit 1
    fi
  ) && mv -T -- "$plan.new" "$plan" || return 1
  FG_RUST_PLAN=$plan
}

fg_rust_plan_row() {
  local marker scope
  printf '%s\t%s\t%s' "$1" "$2" "$3" || return 1
  shift 3
  for marker in "$@"; do
    scope=$(fg_lane_path "$marker") || return 1
    printf '\t/sys/fs/cgroup%s' "$scope" || return 1
  done
  printf '\n'
}

fg_rust_peer_retired() {
  local proof=$1 scope=$2 extra=$3
  [[ -f $proof && ! -L $proof ]] &&
    cmp -s -- "$proof" <(printf 'retired\n') &&
    fg_lane_empty "$scope" &&
    { [[ -z $extra ]] || fg_lane_empty "$extra"; }
}

fg_rust_width() {
  local threads=$1 memory=$2 memory_width
  (( threads > 0 && memory > 0 )) || return 1
  memory_width=$(( memory / (TEST_JOB_MIB - 512) ))
  (( memory_width > 0 )) || return 1
  (( threads <= memory_width )) || threads=$memory_width
  printf '%s\n' "$threads"
}

fg_rust_budget_now() {
  local version threads memory case_cost peers held_threads held_memory proof scope extra read_peers=0
  {
    IFS= read -r version && [[ $version == 2 ]] || return 1
    read -r threads memory case_cost peers || return 1
    while IFS=$'\t' read -r held_threads held_memory proof scope extra; do
      read_peers=$(( read_peers + 1 ))
      [[ -n $scope ]] || return 1
      if ! fg_rust_peer_retired "$proof" "$scope" "$extra"; then
        threads=$(( threads - held_threads ))
        memory=$(( memory - held_memory ))
      fi
    done
  } < "$FG_RUST_PLAN"
  (( read_peers == peers )) || return 1
  FG_CTL_WORKER_THREADS=$(fg_rust_width "$threads" "$memory") || return 1
  FG_CTL_WORKER_MEMORY=$memory
}

fg_rust_lane_budget() {
  # The previous pin fixes its width at launch. Give the small static and check
  # lanes a brief head start; a slow build never holds the Rust suite here.
  local deadline=$(( SECONDS + 3 ))
  while [[ ! -f $FG_CTL_LADDER_DIR/static.retired || ! -f $FG_CTL_LADDER_DIR/check.retired ]]; do
    (( SECONDS < deadline )) || break
    sleep .05
  done
  fg_rust_budget_now
}
