#!/usr/bin/env bash
# Repo-owned entry point for guarded commands and local pin maintenance.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"
source "$CTL_ROOT/scripts/gate/_queue-mode.sh"

usage() { print_help "gate-queue" "run heavy work under the local pin or the legacy lid" \
  'gate-queue run|legacy [--in CHECKOUT] -- COMMAND [ARG…]
  gate-queue trial PIN THREADS MEMORY_MIB [--in CHECKOUT] -- COMMAND [ARG…]
  gate-queue pin LANDED_COMMIT
  gate-queue activate PIN THREADS MEMORY_MIB
  gate-queue deactivate
  gate-queue settle [--not-launched|--retired] RUN
  gate-queue status' \
  "run     use the active installed pin. With no activation, use the legacy lock and lid.
legacy  explicitly run once under the old lock and lid after checking other heavy work is retired.
trial   use an explicit staged pin and resource profile for a proof. Leaves activation unchanged.
        GATE_NATIVE=1 with ./ctl gate or ./ctl test fastgate takes the native route when supported.
pin     build and stage the tracked tree of an exact landed main commit.
        Historical commits need a local main reflog entry for their time as its tip.
activate    the lead enables a staged pin after the guards and pending-run check pass.
deactivate  pause new queued runs and wait for admitted work to settle before returning to legacy.
settle  archive the exact run after verifying its terminal receipt. For an incomplete receipt,
        use --not-launched to check the payload marker, queue snapshot and systemd units for that ID.
        For a run that launched but left no verdict, --retired checks the queue snapshot and
        systemd units, archives it as could-not-run and exits 3.
status  print the current route and any unresolved run IDs." \
  "Workers in a verified enclosing scope reuse it. A red run, interrupt, or unresolved launch never replays automatically."; }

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
if [[ ${1:-} == --in ]]; then
  [[ -n ${2:-} ]] || die "--in needs a checkout"
  worktree=$(cd -- "$2" && pwd -P) || die "cannot open checkout $2"
  shift 2
fi
[[ ${1:-} == -- && $# -ge 2 ]] || die "give -- followed by a command"
shift
if [[ -n ${FG_CTL_QUEUE_SESSION:-} || -n ${GATE_LID:-} ]]; then
  [[ $command == run && $worktree == "$CTL_ROOT" ]] ||
    fg_queue_unavailable "a trial, fallback or cross-checkout run cannot enter from an enclosing job"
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
  trial) exec bash "$wrapper" trial worker "$worktree" "${pin_args[@]}" -- "$@" ;;
  legacy) exec bash "$wrapper" legacy "$worktree" -- "$@" ;;
  run) exec bash "$wrapper" auto worker "$worktree" -- "$@" ;;
esac
