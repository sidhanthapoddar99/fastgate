#!/usr/bin/env bash
# The repo's heavy workers keep their own arguments and verdicts under one outer grant.

# Read the account home the machine queue uses, independent of a worktree's environment.
fg_queue_state() {
  local name password uid group description home shell
  IFS=: read -r name password uid group description home shell < <(getent passwd "$EUID")
  [[ $uid == "$EUID" && $home == /* ]] || return 1
  printf '%s/.local/state/fast-gate-dev\n' "${home%/}"
}

fg_queue_unavailable() {
  printf '✗ gate queue: %s\n' "$*" >&2
  exit 3
}

# queue exec returns a retired verdict only after proving tree retirement. Keep its
# unjudged exit and archive the receipt so a later, explicit legacy run can proceed.
fg_queue_retired_receipt() {
  local receipt=$1 rc=$2
  (( rc == 3 || rc == 130 )) &&
    jq -e --argjson rc "$rc" '.exit_code == $rc and
      (.exec | .ended == "retired" and has("exit_code") and .exit_code == null)' "$receipt" >/dev/null
}

# Read only a real cgroup v2 membership. The path is used below to inspect the kernel limit.
fg_queue_cgroup() {
  local line
  IFS= read -r line < /proc/self/cgroup || return 1
  [[ $line == 0::/* && $line != *'/../'* && $line != *'/./'* ]] || return 1
  printf '%s\n' "${line#0::}"
}

fg_queue_limit_matches() {
  local dir="/sys/fs/cgroup$1" cap swap
  [[ $(stat -f -c %T -- "$dir") == cgroup2fs ]] || return 1
  IFS= read -r cap < "$dir/memory.max" || return 1
  IFS= read -r swap < "$dir/memory.swap.max" || return 1
  [[ $cap == "$2" && $swap == 0 ]]
}

fg_queue_verify_member() {
  local current=$1 scope=$2 slice=$3 lane=${1%/*} stem unit
  [[ $current == "$scope" ]] && return 0
  stem=${slice##*/}
  stem="${stem%.slice}-ladder"
  [[ $current == "${FG_CTL_LANE_SCOPE:-}" && ${lane%/*} == "$slice" &&
     ${lane##*/} == "$stem"*.slice ]] || return 1
  unit=${lane##*/}
  unit=${unit#"$stem"}
  unit=${unit%.slice}
  [[ $unit =~ ^[[:alnum:]]{8}(lint|typecheck|check|parity|gatequeue)$ &&
     ${current##*/} == "ctl-ladder-$unit.scope" ]]
}

fg_queue_verify_inner() {
  local session="$FG_CTL_QUEUE_SESSION" scope slice memory threads build_jobs test_threads checkout current
  [[ -d $session && -O $session && ! -L $session && -f $session/scope && ! -L $session/scope ]] ||
    fg_queue_unavailable "the enclosing job has no verified scope record"
  {
    IFS= read -r scope
    IFS= read -r slice
    IFS= read -r memory
    IFS= read -r threads
    IFS= read -r build_jobs
    IFS= read -r test_threads
  } < "$session/scope" || fg_queue_unavailable "the enclosing scope record is incomplete"
  [[ -f $session/checkout && ! -L $session/checkout ]] &&
    IFS= read -r checkout < "$session/checkout" && [[ $checkout == "$CTL_ROOT" ]] ||
      fg_queue_unavailable "the nested worker belongs to a different checkout"
  current=$(fg_queue_cgroup) || fg_queue_unavailable "could not locate the enclosing scope"
  [[ $scope == "$slice/"* &&
    ${FASTGATE_LEASE:-} == "${session##*/}" && $memory == "${FASTGATE_LEASE_MEMORY:-}" &&
    $threads == "${FASTGATE_LEASE_THREADS:-}" ]] && fg_queue_verify_member "$current" "$scope" "$slice" &&
    fg_queue_limit_matches "$slice" "$memory" ||
      fg_queue_unavailable "the worker is outside its verified lease or the memory limit changed"
  test_settings_apply_grant "$threads" "$memory" "$build_jobs" "$test_threads" ||
    fg_queue_unavailable "the enclosing lease's worker limits are invalid"
}

# The old pin checks for an unthrottled slice before it starts the payload.
# Once the gate verifies that handoff, set a reclaim threshold on its own
# slice. The pin still judges every event at the unchanged hard cap.
fg_gate_memory_high() {
  local current slice memory=${FASTGATE_LEASE_MEMORY:-} page high observed
  [[ $memory =~ ^[1-9][0-9]{0,14}$ ]] || return 1
  current=$(fg_queue_cgroup) || return 1
  slice=${current%/*}
  [[ $current == *.scope && $slice == *.slice ]] || return 1
  fg_queue_limit_matches "$slice" "$memory" || return 1
  page=$(getconf PAGESIZE) || return 1
  [[ $page =~ ^[1-9][0-9]{0,7}$ ]] || return 1
  high=$(( (memory * 9 / 10 / page) * page ))
  (( high > 0 )) || return 1
  timeout 3s systemctl --user set-property --runtime -- "${slice##*/}" "MemoryHigh=$high" ||
    return 1
  IFS= read -r observed < "/sys/fs/cgroup$slice/memory.high" || return 1
  [[ $observed == "$high" ]] && fg_queue_limit_matches "$slice" "$memory" || return 1
  say "· gate memory.high $high bytes · hard cap $memory bytes"
}

fg_queue_verify_legacy_lock() {
  local fd=${FG_CTL_MODE_FD:-} state pid=$BASHPID
  state=$(fg_queue_state) || fg_queue_unavailable "cannot find the mode interlock"
  [[ $fd =~ ^[0-9]+$ && /proc/$pid/fd/$fd -ef $state/mode.lock ]] &&
    awk '$1 == "lock:" && $3 == "FLOCK" && $5 == "WRITE" { found=1 } END { exit !found }' \
      "/proc/$pid/fdinfo/$fd" ||
    fg_queue_unavailable "the legacy worker has no inherited exclusive mode lock"
}

# Called after the worker validates its arguments and resolves TESTING. Returns only when the
# original worker should continue, either on the template's legacy path or inside its own scope.
fg_gate_admit() {
  local name="$1" script="$2"
  shift 2
  FG_GATE_ROUTE=legacy
  if [[ -n ${FG_CTL_QUEUE_SESSION:-} ]]; then
    fg_queue_verify_inner
    FG_GATE_ROUTE=queued
    return
  fi
  if [[ ${FG_CTL_LEGACY:-} == 1 ]]; then
    fg_queue_verify_legacy_lock
    return
  fi
  [[ -z ${GATE_LID:-} ]] || fg_queue_unavailable "the enclosing CTL lid has no mode interlock"
  export FG_CTL_REQUEST_BUILD_JOBS="${TEST_BUILD_JOBS:-}"
  if [[ -n ${FG_CTL_NATIVE_TRIAL_PIN:-} ]]; then
    local pin=$FG_CTL_NATIVE_TRIAL_PIN width=$FG_CTL_NATIVE_TRIAL_WIDTH memory=$FG_CTL_NATIVE_TRIAL_MEMORY
    unset FG_CTL_NATIVE_TRIAL_PIN FG_CTL_NATIVE_TRIAL_WIDTH FG_CTL_NATIVE_TRIAL_MEMORY
    exec bash "$CTL_ROOT/scripts/gate/queue-run.sh" trial "$name" "$CTL_ROOT" "$pin" "$width" "$memory" -- bash "$script" "$@"
  fi
  exec bash "$CTL_ROOT/scripts/gate/queue-run.sh" auto "$name" "$CTL_ROOT" -- bash "$script" "$@"
}

fg_gate_worker() {
  test_settings_prepare
  fg_gate_worker_ready "$@"
}

fg_gate_worker_ready() {
  fg_gate_admit "$@"
  FG_GATE_THREADS= FG_GATE_MEMORY=
  if [[ -n ${FG_CTL_WORKER_THREADS:-}${FG_CTL_WORKER_MEMORY:-} ]]; then
    source "$CTL_ROOT/scripts/gate/_schedule.sh"
    fg_gate_narrow_worker || fg_queue_unavailable "the worker's planned budget exceeds its grant"
  fi
  test_settings_line
}

fg_gate_cache_requested() {
  [[ ${TEST_RESULTS_CACHE:-0} == 1 && ${CTL_MERGE:-} != 1 && ${GATE_REUSE:-1} != 0 ]]
}

fg_gate_request_binary() {
  [[ $FG_GATE_ROUTE == queued ]] || return 1
  local request="$FG_CTL_QUEUE_SESSION/request" checkout binary cache source
  fg_queue_file "$request" || return 1
  {
    IFS= read -r checkout && IFS= read -r binary && IFS= read -r cache || return 1
    IFS= read -r source || source=
  } < "$request" || return 1
  [[ $checkout == "$CTL_ROOT" && $binary == /* && -x $binary ]] &&
    fg_queue_file "$binary" || return 1
  case $1 in
    cache) [[ $cache == 1 ]] || return 1 ;;
    active) [[ $source == active || $source == active-trial ]] || return 1 ;;
  esac
  printf '%s\n' "$binary"
}

fg_gate_cache_binary() {
  local binary git_dir lock
  binary=$(fg_gate_request_binary cache) || return 1
  git_dir=$(git rev-parse --absolute-git-dir) || return 1
  lock="$git_dir/ctl-gate.lock"
  # Warm slots can inherit the shared Git directory's group-writable mode.
  # The adapter checks that this regular file actually carries the exclusive lock.
  [[ -f $lock && ! -L $lock && -O $lock && -r $lock && -w $lock ]] || return 1
  printf '%s\n' "$binary"
}

fg_gate_native_binary() {
  local binary directory
  binary=$(fg_gate_request_binary active) || return 1
  directory=${binary%/binary}
  [[ ${directory##*/} =~ ^[0-9]+\.[0-9]+\.[0-9]+-([0-9a-f]{40})$ ]] || return 1
  # This landed pin is the first to build borrowed Rust targets on disk.
  git -C "$CTL_ROOT" merge-base --is-ancestor bdbe45f17354c09b75c7e51856c931ffb2ef38c4 \
    "${BASH_REMATCH[1]}" 2>/dev/null || return 1
  printf '%s\n' "$binary"
}

# Give an uncached suite a private Go cache for the lifetime of the invocation.
fg_gate_go_fixture() (
  local runtime="${FG_TEST_RUNTIME:-$PWD/target/fixture-runtime}" cache="" bytes="${FASTGATE_LEASE_MEMORY:-0}"
  [[ $runtime == /* ]] || die "the fastgate fixture runtime must be an absolute path"
  # Queue tmpfs counts against the grant. The 8 GiB profile leaves less room for
  # test processes, so only grants of at least 16 GiB put this cache there.
  if [[ ${FG_GATE_ROUTE:-} == queued && $bytes =~ ^[1-9][0-9]{0,14}$ &&
        $bytes -ge $((16 * 1024 * 1024 * 1024)) && ${TMPDIR:-} == /* &&
        -d $TMPDIR && -O $TMPDIR ]] &&
     [[ $(stat -f -c %T -- "$TMPDIR" 2>/dev/null) == tmpfs ]]; then
    cache=$(mktemp -d -- "$TMPDIR/go-cache.XXXXXXXX" 2>/dev/null) || cache=""
  fi
  if [[ -z $cache ]]; then
    ( umask 077; mkdir -p -- "$runtime" ) || return
    cache=$(mktemp -d -- "$runtime/go-cache.XXXXXXXX") || return
  fi
  trap 'rm -rf -- "$cache"' EXIT
  FG_TEST_GO_CACHE="$cache" "$@"
)

fg_gate_native_capacity() {
  [[ $("$1" __ctl-suite-capacity 2>/dev/null) == 2 ]]
}

fg_gate_native_test() (
  local config threads=$RUST_TEST_THREADS
  [[ $RUST_TEST_THREADS =~ ^[1-9][0-9]*$ && $CARGO_BUILD_JOBS =~ ^[1-9][0-9]*$ ]] ||
    die "the fastgate test runner needs positive compiler and test worker limits"
  if [[ ${FG_CTL_RUST_WIDTH_MAX:-} =~ ^[1-9][0-9]{0,4}$ &&
        -n ${FG_CTL_RUST_WIDTH_PLAN:-} ]] && fg_gate_native_capacity "$1"; then
    threads=$FG_CTL_RUST_WIDTH_MAX
  else
    unset FG_CTL_RUST_WIDTH_PLAN
  fi
  config=$(mktemp --suffix=.toml "$CTL_ROOT/.fastgate-tests-XXXXXXXX") || return
  trap 'rm -f -- "$config"' EXIT
  cat > "$config" <<EOF || return
[defaults]
rust-runner = "fastgate"

[target.fastgate]
runner = "rust"
cwd = "apps/fastgate"
manifest = "apps/fastgate/Cargo.toml"
budget = "2m"
timeout = "15m"
threads = $threads

[target.fastgate.env]
CARGO_BUILD_JOBS = "$CARGO_BUILD_JOBS"
RUST_TEST_THREADS = "$RUST_TEST_THREADS"
EOF
  fg_gate_go_fixture "$1" run --config "$config" --no-cache --no-fail-fast fastgate
)

# The product's test binaries create private ledgers. They inherit the kernel envelope and worker
# caps, while CTL siblings keep the explicit borrowed context for the rest of the ladder.
fg_gate_rust_test() {
  local -a child=() runner=()
  local binary prefix
  if [[ $1 == fastgate && $FG_GATE_ROUTE == queued ]]; then
    child=(env -u FASTGATE_LEASE -u FASTGATE_LEASE_THREADS -u FASTGATE_LEASE_MEMORY
      -u FASTGATE_LEASE_SLOTS -u FG_CTL_QUEUE_SESSION)
  fi
  if [[ $1 == fastgate ]] && fg_gate_cache_requested; then
    if binary=$(fg_gate_cache_binary) &&
       prefix=$(jq -cn --arg binary "$binary" '[$binary, "__ctl-test-cache", "fastgate", "--"]'); then
      runner=(--config "target.\"cfg(all())\".runner=$prefix")
    fi
  fi
  # A fresh path would change the inputs to the verified Cargo results cache.
  if [[ $1 == fastgate && $PWD == "$CTL_ROOT/apps/fastgate" && ${#runner[@]} == 0 ]]; then
    if binary=$(fg_gate_native_binary); then
      if fg_gate_cache_requested; then warn "fastgate results cache unavailable. Running fastgate's runner."; fi
      fg_gate_native_test "$binary"
      return
    fi
    warn "No compatible active fastgate pin for this run. Running cargo test."
    fg_gate_go_fixture "${child[@]}" cargo test
  else
    "${child[@]}" cargo "${runner[@]}" test
  fi
}
