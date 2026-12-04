#!/usr/bin/env bash
# Repo-owned entry point for guarded commands and local pin maintenance.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"
source "$CTL_ROOT/scripts/gate/_queue-mode.sh"

valid_estimate_key() {
  local LC_ALL=C
  [[ $1 =~ ^[A-Za-z0-9._-]{1,64}$ ]]
}

usage() { print_help "gate-queue" "run heavy work under the local pin or the legacy lid" \
  'gate-queue run [--in CHECKOUT] [--threads N] [--memory SIZE] [--short] [--estimate KEY] -- COMMAND [ARG…]
  gate-queue legacy [--in CHECKOUT] -- COMMAND [ARG…]
  gate-queue trial PIN THREADS MEMORY_MIB [--in CHECKOUT] [--threads N] [--memory SIZE] [--short] [--estimate KEY] -- COMMAND [ARG…]
  gate-queue pin LANDED_COMMIT
  gate-queue activate PIN THREADS MEMORY_MIB
  gate-queue deactivate
  gate-queue settle [--not-launched|--retired] RUN
  gate-queue status' \
  "run     use the active installed pin. With no activation, use the legacy lock and lid.
        --threads N requests an exact width within the active profile and available cores.
        --memory SIZE sets the hard cap for this run, such as 512M or 8G.
        --short uses the edit lane and defaults to 1 thread and 512M.
        --estimate KEY uses a compatible pin's recorded peaks for this workload, with memory as a ceiling.
        Resource options require an active pin and a new queue lease.
legacy  explicitly run once under the old lock and lid after checking other heavy work is retired.
trial   use an explicit staged pin and resource profile for a proof. Accepts the same resource options as run.
        Leaves activation unchanged. With no resource options, a capable pin can take the native route
        for ./ctl gate, ./ctl test fastgate or ./ctl merge when the staged pin supports it.
pin     build and stage the tracked tree of an exact landed main commit.
        Historical commits need a local main reflog entry for their time as its tip.
activate    the lead enables a staged pin after the guards and pending-run check pass.
deactivate  pause new queued runs and wait for admitted work to settle before returning to legacy.
settle  archive the exact run after verifying its terminal receipt. For an incomplete receipt,
        use --not-launched to check the payload marker, queue snapshot and systemd units for that ID.
        For a run that launched but left no verdict, --retired checks the queue snapshot and
        systemd units, archives it as could-not-run and exits 3.
status  print the current route and any unresolved run IDs." \
  "Workers in a verified enclosing scope reuse it. A compatible pin retries once at the declared cap when the kernel proves exhaustion of a smaller learned cap. Red verdicts, interrupts and unresolved launches stop the invocation."; }

command="${1:-help}"
case "$command" in help|-h|--help) usage; exit 0 ;; esac
shift
pin_args=()
case "$command" in
  status)
    (( $# == 0 )) || die "gate-queue status takes no arguments"
    fg_queue_open_state
    if fg_queue_is_draining; then
      say "deactivation is draining. Queued admissions are paused."
    elif fg_queue_has_active; then
      fg_queue_active_pin || fg_queue_unavailable "the active pin record is invalid"
      say "active pin: $FG_QUEUE_BINARY"
    else
      say "legacy is the default"
    fi
    for pending in "$FG_QUEUE_STATE/pending/"*; do
      if [[ -e $pending || -L $pending ]]; then say "unsettled run: ${pending##*/}"; fi
    done
    exit 0 ;;
  pin|activate|deactivate|settle)
    [[ -z ${FG_CTL_QUEUE_SESSION:-} && -z ${GATE_LID:-} ]] ||
      fg_queue_unavailable "pin maintenance must run outside enclosing jobs"
    wrapper="$CTL_ROOT/scripts/gate/queue-run.sh"
    if [[ $command == pin ]]; then
      [[ $# == 1 ]] || die "pin needs a landed main commit"
      exec bash "$wrapper" legacy "$CTL_ROOT" -- bash "$CTL_ROOT/scripts/gate/queue-pin-stage.sh" "$1"
    fi
    if [[ $command == settle ]]; then
      exec bash "$wrapper" settle "$@"
    fi
    if [[ $command == deactivate ]]; then
      [[ $# == 0 ]] || die "deactivate takes no arguments"
      exec bash "$wrapper" deactivate
    fi
    [[ $# == 3 ]] || die "activate needs a staged pin, threads and memory in MiB"
    exec bash "$wrapper" activate "$@" ;;
  trial)
    (( $# >= 4 )) || die "trial needs a pin, thread ceiling, memory in MiB and a command"
    pin_args=("$1" "$2" "$3"); shift 3 ;;
  run|legacy) ;;
  *) usage; exit 2 ;;
esac
worktree="$CTL_ROOT"
selected_checkout= threads= memory= short=0 estimate=
while [[ -n ${1:-} && $1 != -- ]]; do
  if [[ $1 == --in ]]; then
    [[ -z $selected_checkout && -n ${2:-} && $2 != -- ]] || die "give one checkout after --in"
    worktree=$(cd -- "$2" && pwd -P) || die "cannot open checkout $2"
    selected_checkout=1
    shift 2
    continue
  fi
  [[ $command != legacy ]] || die "unknown gate-queue legacy option: $1"
  case "$1" in
    --threads)
      [[ -z $threads && ${2:-} =~ ^[1-9][0-9]{0,3}$ ]] || die "give one thread count from 1 to 9999 after --threads"
      threads=$2; shift 2 ;;
    --memory)
      [[ -z $memory && -n ${2:-} && $2 != -- ]] || die "give one size after --memory, such as 512M or 8G"
      test_size_mib "$2" --memory >/dev/null
      memory=$2; shift 2 ;;
    --short)
      [[ $short == 0 ]] || die "give --short once"
      short=1; shift ;;
    --estimate)
      [[ -z $estimate && ${2:-} != -- ]] && valid_estimate_key "${2:-}" ||
        die "--estimate needs a workload name of up to 64 letters, digits, dots, hyphens or underscores"
      estimate=$2; shift 2 ;;
    *) die "unknown gate-queue $command option: $1" ;;
  esac
done
[[ ${1:-} == -- && $# -ge 2 ]] || die "give -- followed by a command"
shift
resources=()
if [[ $short == 1 ]]; then
  threads=${threads:-1}
  memory=${memory:-512M}
fi
if [[ -n $threads$memory$estimate ]]; then resources=(--resources "$threads" "$memory" "$short" "$estimate"); fi
if [[ -n ${FG_CTL_QUEUE_SESSION:-} || -n ${GATE_LID:-} ]]; then
  [[ $command == run && $worktree == "$CTL_ROOT" ]] ||
    fg_queue_unavailable "a trial, fallback or cross-checkout run cannot enter from an enclosing job"
  (( ${#resources[@]} == 0 )) || fg_queue_unavailable "resource options require a new queue lease outside the enclosing job"
  if [[ -n ${FG_CTL_QUEUE_SESSION:-} ]]; then
    test_settings_prepare
    fg_queue_verify_inner
  else
    fg_queue_verify_legacy_lock
  fi
  exec "$@"
fi
wrapper="$CTL_ROOT/scripts/gate/queue-run.sh"
case "$command" in
  trial) exec bash "$wrapper" trial worker "$worktree" "${pin_args[@]}" "${resources[@]}" -- "$@" ;;
  legacy) exec bash "$wrapper" legacy "$worktree" -- "$@" ;;
  run) exec bash "$wrapper" auto worker "$worktree" "${resources[@]}" -- "$@" ;;
esac
