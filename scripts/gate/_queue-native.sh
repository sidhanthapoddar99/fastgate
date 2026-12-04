#!/usr/bin/env bash
# Native gate admission takes its own leases. Keep the CTL handoff and legacy
# fences around that supervisor without placing it inside a second lease.
# Only preflight can return 125 and select the CTL fallback. Once the pin
# starts a gate, its result owns the invocation, including a could-not-run.
fg_gate_native_requested() {
  case ${GATE_NATIVE:-1} in
    1) return 0 ;;
    0) return 1 ;;
    *) die "GATE_NATIVE wants 0 or 1 (got: $GATE_NATIVE)" ;;
  esac
}

fg_gate_native_ladder() (
  fg_gate_native_requested || return 125
  case ${GATE_REUSE:-1} in
    0|1) ;;
    *) die "GATE_REUSE wants 0 or 1 (got: $GATE_REUSE)" ;;
  esac
  [[ -z ${FG_CTL_QUEUE_SESSION:-}${FG_CTL_LEGACY:-}${GATE_LID:-} ]] || return 125
  fg_queue_open_state
  fg_queue_refuse_outer_lock
  fg_queue_admission_take
  fg_gate_native_pin || return 125

  local help word need_reuse=1
  local -a native_args=("$@")
  for word; do
    if [[ $word == --no-cache ]]; then need_reuse=0; fi
  done
  if [[ ${GATE_REUSE:-1} == 0 && $need_reuse == 1 ]]; then
    native_args+=(--no-cache)
    need_reuse=0
  fi
  help=$("$FG_QUEUE_BINARY" gate --help) || return 125
  [[ $help == *--max-threads* && $help == *--max-memory* &&
     $help == *--test-all* && $help == *--no-cache* ]] || return 125
  if [[ -n ${FG_LANDING_PRESUBMIT_BASE:-} ]]; then
    "$FG_QUEUE_BINARY" land --help >/dev/null 2>&1 || return 125
  fi
  for word; do
    case $word in
      --test-presubmit)
        "$FG_QUEUE_BINARY" gate --test-presubmit probe --help >/dev/null 2>&1 || return 125
        export FASTGATE_SEED_BUILDS=0 ;;
      --test-target|--test-all|--require-test-target|--require-check-hook)
        [[ $help == *"$word"* ]] || return 125 ;;
    esac
  done
  fg_gate_native_execute "$need_reuse" "${native_args[@]}"
)

# Keep a staged native supervisor outside queue exec. Its own lanes admit against
# this profile; a CTL fallback still enters through the same verified trial.
fg_queue_trial_native() {
  local key=$1 width=$2 memory=$3
  shift 3
  [[ ${1:-} == -- && $# -ge 3 &&
    ( $2 == ./ctl || $2 == "$CTL_ROOT/ctl" ) ]] || return 0
  case $3 in
    merge) ;;
    gate|test) fg_gate_native_requested || return 0 ;;
    *) return 0 ;;
  esac
  exec {mode_fd}>&-
  FG_CTL_NATIVE_TRIAL_PIN=$key FG_CTL_NATIVE_TRIAL_WIDTH=$width FG_CTL_NATIVE_TRIAL_MEMORY=$memory \
    exec "${@:2}"
}

fg_gate_native_pin() {
  if [[ -n ${FG_CTL_NATIVE_TRIAL_PIN:-} ]]; then
    fg_queue_profile "$FG_CTL_NATIVE_TRIAL_PIN" "$FG_CTL_NATIVE_TRIAL_WIDTH" "$FG_CTL_NATIVE_TRIAL_MEMORY" ||
      fg_queue_unavailable "the trial pin or resource profile is invalid"
  else
    fg_queue_has_active && fg_queue_active_pin
  fi
}

fg_gate_native_execute() {
  local reuse=$1
  shift
  # Resolve the checkout's tools before the pin dispatches tests into other projects and homes.
  # The compatibility workers use the same activation through require_tools.
  activate_tools || return 3
  # The native supervisor acquires the checkout lock exclusively.
  fg_queue_legacy_fence -s
  source "$CTL_ROOT/scripts/gate/_queue-fd.sh"
  local cores width=$FG_QUEUE_PROFILE_WIDTH memory=$FG_QUEUE_PROFILE_MEMORY requested rc=0 fence_copies owner=$BASHPID
  fence_copies=$(fg_queue_fence_copies "$owner" "$mode_fd" "$FG_QUEUE_HEAVY_FD" "$GATE_LOCK_FD") ||
    fg_queue_unavailable "cannot verify the acquired native gate fences"
  cores=$(test_core_count "$(test_allowed_cores)") || fg_queue_unavailable "cannot read available CPUs"
  (( width <= cores )) || width=$cores
  if [[ -n ${TEST_MEMORY:-} ]]; then
    requested=$(test_memory_budget_mib) || return 2
    (( memory <= requested )) || memory=$requested
  fi
  unset FG_CTL_NATIVE_TRIAL_PIN FG_CTL_NATIVE_TRIAL_WIDTH FG_CTL_NATIVE_TRIAL_MEMORY
  export FASTGATE_GUARD=required
  if [[ ${FG_LANDING_TIMINGS:-} == 1 ]]; then set -- --json "$@"; fi
  # The Go fixtures can run without a CTL-created cache. A random cache path
  # each time would change the inherited environment bound by the Rust proof.
  local -a launcher=()
  if (( ! reuse )); then launcher=(fg_gate_go_fixture); fi
  FG_CTL_FENCE_COPIES="$fence_copies" FG_TEST_RUNTIME="$CTL_ROOT/apps/fastgate/target/fixture-runtime" \
    "${launcher[@]}" "$FG_QUEUE_BINARY" gate --config "$CTL_ROOT/fastgate.toml" \
    --max-threads "$width" --max-memory "${memory}MiB" "$@" || rc=$?
  (( rc != 125 )) || fg_queue_unavailable "the verified pin returned an invalid gate verdict"
  return "$rc"
}

fg_gate_native_fallback() {
  fg_gate_native_requested || return 0
  [[ -z ${FG_CTL_QUEUE_SESSION:-}${FG_CTL_LEGACY:-}${GATE_LID:-} ]] || return 0
  warn "native gate unavailable for this run. CTL will run without cache."
  export GATE_REUSE=0
}

# Build the native test contract from the same row CTL would execute.
fg_gate_native_contract() {
  local name=$1 folder=$2 ecosystem=$3
  if gate_target_marked "$name" worker; then
    jq -cn --arg name "$name" --arg worker "scripts/test/$name.sh" \
      '{name: $name, launch: {runner: "command", argv: ["bash", $worker, "--gate-payload"]}}'
  elif [[ $name == fastgate && $ecosystem == rust ]]; then
    jq -cn --arg name "$name" --arg folder "$folder" \
      '{name: $name, launch: {runner: "rust", cwd: $folder, manifest: ($folder + "/Cargo.toml")}}'
  else
    return 1
  fi
}

fg_gate_native_ladder_contracts() {
  local name folder ecosystem contract
  while read -r name folder ecosystem; do
    [[ -d $CTL_ROOT/$folder ]] || continue
    contract=$(fg_gate_native_contract "$name" "$folder" "$ecosystem") || return 1
    native_args+=(--require-test-target "$contract")
  done < <(gate_target_rows test)
  native_args+=(--require-check-hook '["./ctl","check"]')
}

# The native test worker starts a command under its own verified scope.
# Nested parity captures must stay under that scope's slice.
fg_gate_payload() {
  local scope memory=${FASTGATE_LEASE_MEMORY:-} id=${FASTGATE_LEASE:-}
  source "$CTL_ROOT/scripts/gate/_queue-scope.sh"
  if ! scope=$(fg_queue_payload_slice "$id" "$memory"); then
    fg_queue_unavailable "the native gate target has no verified capped scope"
  fi
  FG_GATE_ROUTE=queued
  FG_GATE_PAYLOAD_SLICE=$scope
}
