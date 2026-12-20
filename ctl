#!/usr/bin/env bash
# ctl — fastgate control plane. Drop at repo root (chmod +x, no extension — it's the public API).
#
# A THIN ROUTER. It sources scripts/common/_lib.sh, dispatches each subcommand to its worker
# (scripts/<group>/<name>.sh).
# Every command supports -h / --help; colors auto-disable when piped or NO_COLOR is set.
#
# THIS IS THE FLOOR, NOT THE CEILING. Add the verbs the project needs (train, seed, deploy,
# sqlx-prepare, …): one worker at scripts/<group>/<name>.sh (preamble from _lib.sh, a usage()),
# one `row` in ctl_help below, one `run <group>/<name>` line in the case. New groups are fine.
# Logic never lives in this file. Delete verbs that stop being used.
#
#   Configuration  setup [env] · check · status
#   Worktrees      worktree create|list|remove|trim (named worktrees on a pool of warm slots in .worktrees/)
#   Releases       release status (what the release workflows on GitHub would publish)
#
# The installed fastgate checks and lands work: `fastgate run` tests, `fastgate gate` runs the ladder
# (lint, typecheck, test, check) and `fastgate merge <branch>` lands a branch on main.
#   Benchmarks     aws up|status|push|run|stop|pull|down|daily|fleet (tagged servers that end by themselves)
#
set -euo pipefail
# The physical path (pwd -P): a checkout reached through a symlink still has one path, and builds,
# process records and locks must all see that one path.
CTL_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
source "$CTL_ROOT/scripts/common/_lib.sh"
cd "$CTL_ROOT"

# route to a worker: ctl <cmd> → exec scripts/<file>.sh, passing the rest verbatim
run() { local s="$CTL_ROOT/scripts/$1.sh"; shift; [[ -f $s ]] || die "missing $s — ship it in scripts/"; exec bash "$s" "$@"; }

ctl_help() {
  printf '%s%s%s — control plane. One entrypoint for development and checks.\n\n' "$C_B$C_CYN" "ctl" "$C_RESET"
  printf '%sChecks%s (the installed fastgate: fastgate run · fastgate gate · fastgate merge <branch>)\n' "$C_B" "$C_RESET"
  row "check"                           "the repo contract — layout, environment, brief and source budgets"
  printf '\n%sConfiguration%s\n' "$C_B" "$C_RESET"
  row "setup"                           "create .env, generate declared credentials, create storage dirs, install toolchains + deps"
  row "setup env"                       "only .env, generated credentials and storage dirs — installs nothing"
  row "status"                          "config doctor (env · runtimes · docker · deps)"
  printf '\n%sWorktrees%s (work in the warm slot .worktrees/slot-<n> that create prints)\n' "$C_B" "$C_RESET"
  row "worktree create <name> [--from R]" "put a free slot on branch <name> and print its path"
  row "worktree list"                   "each slot: branch or free · clean or dirty · merged · builds · last use"
  row "worktree remove <name>"          "free the slot of a clean, merged branch; keep the branch and the builds"
  row "worktree trim [--days N] [--dry-run]" "delete Cargo outputs no build used for N days, in every slot"
  printf '\n%sReleases%s (published by the release workflows on GitHub after the CI gate passes)\n' "$C_B" "$C_RESET"
  row "release status"                  "each released part: its version here, its tag, whether the registry and GitHub have it"
  printf '\n%sBenchmarks on AWS%s (one server tagged project=fastgate; every command takes --dry-run)\n' "$C_B" "$C_RESET"
  row "aws up [--type T] [--name N] [--hours N]" "start a server, and prove that it ends by itself; --type for a bigger one"
  row "aws status"                      "each server's id, age, time left, cost so far and plan, and the sum"
  row "aws push --commit REF | --slot NAME" "send that fastgate, the bench scripts and the private projects, and build there"
  row "aws run <plan>"                  "start one benchmark plan on the idle server"
  row "aws stop"                        "end the running plan and everything it started; the server stays"
  row "aws pull [--to DIR]"             "copy every run's results here"
  row "aws down [--all] [--force]"      "pull the results, end the server, and prove that it and its disk are gone"
  row "aws daily --commit REF"          "up, push, run, pull and down in one go"
  row "aws fleet <file> --commit REF"   "a file's plans on several servers at once; started again, it goes on"
  printf '%s-h/--help works on every command:  ctl <command> --help%s\n' "$C_DIM" "$C_RESET"
}

cmd="${1:-help}"; shift || true
case "$cmd" in
  # ── configuration ────────────────────────────────────────
  setup)    run config/setup  "$@" ;;   # `setup env` too: one worker, one env step
  check)    run config/check  "$@" ;;
  status)   run config/status "$@" ;;
  # ── worktrees ────────────────────────────────────────────
  worktree) run worktree/worktree "$@" ;;
  # ── releases ─────────────────────────────────────────────
  release)  sub="${1:-}"
            case "$sub" in
              status) shift; run release/status "$@" ;;
              ""|-h|--help) print_help release "what the release workflows on GitHub publish" 'release status [-h]' \
                $'Subcommands\n  status   each released part: its version here, its tag, and whether the registry and GitHub have it\n\nPublishing runs on GitHub, never here: a release workflow publishes a new version after the CI gate passes.' ;;
              *) err "unknown release subcommand: $sub"; say "run ${C_B}ctl release --help${C_RESET}"; exit 1 ;;
            esac ;;
  # ── benchmarks on AWS ────────────────────────────────────
  aws)      sub="${1:-}"
            case "$sub" in
              up|status|push|run|stop|pull|down|daily|fleet) shift; run "aws/$sub" "$@" ;;
              ""|-h|--help) print_help aws "run benchmarks on AWS servers" 'aws up|status|push|run|stop|pull|down|daily|fleet [-h]' \
                $'Subcommands\n  up       start the server, and prove that it ends by itself\n  status   its id, age, time left, cost so far and plan\n  push     send a fastgate commit or worktree and the bench scripts, and build there\n  run      start one benchmark plan\n  stop     end the running plan and everything it started\n  pull     copy every run\'s results here\n  down     pull, end the server, and prove that it and its disk are gone\n  daily    all of these in one go\n  fleet    a file of plans on several servers side by side\n\nSeveral servers may run when each has a --name. A command that changes one then needs that --name.\nSettings are in the AWS section of .env. Every subcommand takes --dry-run, which calls neither AWS nor ssh.' ;;
              *) err "unknown aws subcommand: $sub"; say "run ${C_B}ctl aws --help${C_RESET}"; exit 1 ;;
            esac ;;
  # ── meta ─────────────────────────────────────────────────
  help|-h|--help) ctl_help | help_wrap ;;
  *)        err "unknown command: $cmd"; say "run ${C_B}ctl --help${C_RESET} for the command list"; exit 1 ;;
esac
