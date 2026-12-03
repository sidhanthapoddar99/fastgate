#!/usr/bin/env bash
# Keep sibling workers within the verified outer lease. Each compiler slot is
# budgeted at TEST_JOB_MIB. Leave one such slot of headroom for cache and linking.
fg_gate_limits() {
  local cores
  cores=$(test_core_count "$(test_allowed_cores)") || return 1
  FG_GATE_THREADS=${RUST_TEST_THREADS:-$cores}
  [[ $FG_GATE_THREADS =~ ^[1-9][0-9]{0,4}$ ]] || return 1
  if [[ $FG_GATE_ROUTE == queued ]]; then
    [[ ${FASTGATE_LEASE_THREADS:-} =~ ^[1-9][0-9]{0,4}$ ]] || return 1
    (( FG_GATE_THREADS <= FASTGATE_LEASE_THREADS )) || FG_GATE_THREADS=$FASTGATE_LEASE_THREADS
  fi
  (( FG_GATE_THREADS <= cores )) || FG_GATE_THREADS=$cores
  FG_GATE_MEMORY=$(test_memory_budget_mib) || return 1
  if [[ ${GATE_LID:-} =~ ^[1-9][0-9]*$ ]] && (( FG_GATE_MEMORY > GATE_LID )); then
    FG_GATE_MEMORY=$GATE_LID
  fi
}

fg_gate_serial_memory() {
  # For a lone worker, preserve the test width and reserve build headroom
  # whenever the lease has more than one compiler slot to divide.
  local usable=$(( FG_GATE_MEMORY - TEST_JOB_MIB ))
  (( usable >= TEST_JOB_MIB )) || usable=$FG_GATE_MEMORY
  printf '%s\n' "$usable"
}

fg_gate_narrow_worker() {
  local threads=${FG_CTL_WORKER_THREADS:-} memory=${FG_CTL_WORKER_MEMORY:-} jobs test_slots
  unset FG_CTL_WORKER_THREADS FG_CTL_WORKER_MEMORY
  [[ -n $threads || -n $memory ]] || return 0
  [[ $threads =~ ^[1-9][0-9]{0,4}$ && $memory =~ ^[1-9][0-9]{0,8}$ ]] || return 1
  fg_gate_limits || return 1
  (( threads <= FG_GATE_THREADS && memory <= FG_GATE_MEMORY )) || return 1
  jobs=$(( memory / TEST_JOB_MIB ))
  (( jobs >= 1 )) || jobs=1
  (( jobs <= threads )) || jobs=$threads
  (( CARGO_BUILD_JOBS <= jobs )) || CARGO_BUILD_JOBS=$jobs
  # Eight GiB has room for four test cases and the link/cache reserve. The
  # runtime share grows with memory even when the compiler count stays lower.
  test_slots=$(( memory / (TEST_JOB_MIB - 512) ))
  (( test_slots >= 1 )) || test_slots=1
  (( threads <= test_slots )) || threads=$test_slots
  export CARGO_BUILD_JOBS RUST_TEST_THREADS="$threads"
  export NEXTEST_TEST_THREADS="$threads" CMAKE_BUILD_PARALLEL_LEVEL="$CARGO_BUILD_JOBS"
  export CTEST_PARALLEL_LEVEL="$threads"
  # Keep the outer grant and its verification values intact in nested workers.
  FG_GATE_THREADS=$threads FG_GATE_MEMORY=$memory
}

# One slot for the shell checks, one for static Rust at modest widths. At wider
# grants Clippy gets one job per eight threads while the test lane has most of
# the budget. The test lane needs room for a four-thread Rust suite and peers.
fg_gate_ladder_plan() {
  local static=$(( FG_GATE_THREADS / 8 )) check_mem=512 static_mem
  (( static >= 1 )) || static=1
  static_mem=$(( static * TEST_JOB_MIB ))
  TEST_LANE_THREADS=$(( FG_GATE_THREADS - static - 1 ))
  TEST_LANE_MEMORY=$(( FG_GATE_MEMORY - static_mem - check_mem - TEST_JOB_MIB ))
  (( TEST_LANE_THREADS >= 6 && TEST_LANE_MEMORY >= 5 * TEST_JOB_MIB )) || return 1
  STATIC_LANE_THREADS=$static STATIC_LANE_MEMORY=$static_mem
}

fg_gate_suite_plan() {
  local parity=0 wrapper=0 share memory_width
  [[ $1 == 0 ]] || parity=$(( FG_GATE_THREADS / 5 ))
  [[ $1 == 0 || $parity != 0 ]] || parity=1
  [[ $2 == 0 ]] || wrapper=1
  if (( parity > 0 )) && [[ ${3:-0} == 1 ]]; then
    # A runner that can grow benefits from the oracle finishing sooner.
    share=$(( FG_GATE_THREADS / 3 ))
    memory_width=$(( (FG_GATE_MEMORY - wrapper * 512) / TEST_JOB_MIB - 3 ))
    (( share <= FG_GATE_THREADS - wrapper - 4 )) || share=$(( FG_GATE_THREADS - wrapper - 4 ))
    (( share <= memory_width )) || share=$memory_width
    (( share <= parity )) || parity=$share
  fi
  PARITY_LANE_THREADS=$parity
  PARITY_LANE_MEMORY=$(( parity * TEST_JOB_MIB ))
  WRAPPER_LANE_MEMORY=$(( wrapper * 512 ))
  RUST_LANE_THREADS=$(( FG_GATE_THREADS - parity - wrapper ))
  RUST_LANE_MEMORY=$(( FG_GATE_MEMORY - PARITY_LANE_MEMORY - WRAPPER_LANE_MEMORY ))
  (( parity + wrapper > 0 && RUST_LANE_THREADS >= 4 && RUST_LANE_MEMORY >= 3 * TEST_JOB_MIB ))
}
