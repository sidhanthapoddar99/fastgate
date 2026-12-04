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
#   Development    dev · dev db · dev stop · ps · stop
#   Gates          gate [static|dynamic] [--changed | --delta <base> | --all] [--dry-run] · gate <rung> (lint typecheck dead audit test check build e2e)
#                  gate clones|fuzz|perf run BY NAME — not in the ladder
#   Configuration  setup [env] · check · status
#   Worktrees      worktree create|list|remove|trim (named worktrees on a pool of warm slots in .worktrees/)
#   Releases       merge · release status (what the release workflows on GitHub would publish)
#
# Run `ctl <command> --help` for any command.

set -euo pipefail
# The physical path (pwd -P): a checkout reached through a symlink still has one path, and builds,
# process records and locks must all see that one path.
CTL_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
source "$CTL_ROOT/scripts/common/_lib.sh"
cd "$CTL_ROOT"

# route to a worker: ctl <cmd> → exec scripts/<file>.sh, passing the rest verbatim
run() { local s="$CTL_ROOT/scripts/$1.sh"; shift; [[ -f $s ]] || die "missing $s — ship it in scripts/"; exec bash "$s" "$@"; }

ctl_help() {
  printf '%s%s%s — control plane. One entrypoint for dev.\n\n' "$C_B$C_CYN" "ctl" "$C_RESET"
  printf '%sDevelopment%s (host loop)\n' "$C_B" "$C_RESET"
  row "dev [app…] [--detach] [--all]"   "reuse or start the data core, migrate, then host apps with reload"
  row "dev db [--detach] | dev db stop" "the data core alone: start it detached and migrate · stop it"
  row "dev stop [--all]"                "stop the dev apps and keep the data core · --all: stop everything"
  row "ps [--list | kill [port…]]"      "browse everything running — attach · kill · port map"
  row "stop [--dry-run]"                "stop owned host processes, then project containers; keep data"
  printf '\n%sTest%s\n' "$C_B" "$C_RESET"
  row "test [--all] [app…]"             "presubmit tests in a worktree · --all runs full suites"
  row "parity [filter]"                 "fastgate's selection against Studio's own targets.sh (tools/parity)"
  printf '\n%sGates%s (the ladder — a repo without CI runs it here; with CI, CI runs it)\n' "$C_B" "$C_RESET"
  row "gate [--changed] [--dry-run]"    "the default: the listed rungs and targets the uncommitted changes reach; check always runs"
  row "gate --delta <base> [--dry-run]" "the same for the changes since a branch, a commit or a date-time (YYYY-MM-DD [HH:MM])"
  row "gate --all | gate all"           "every listed rung on every target — only when truly required"
  row "gate … [-q]"                     "one line per green rung; a red rung still prints in full (the forms above)"
  row "gate … --cpus|--build-jobs|--memory" "this run's cores, compiler jobs, memory; each overrides .env TESTING (the forms above)"
  row "gate static | dynamic"           "the listed rungs that read the code · the ones that run it, in any mode"
  row "gate lint [app…] [--staged]"     "ruff · clippy · oxlint · gofmt   (--staged: the pre-commit hook)"
  row "gate typecheck [app…]"           "tsc · mypy · cargo check · go vet"
  row "gate dead"                       "dead-code census: knip ×2 · deptry · cargo udeps — zero findings"
  row "gate audit"                      "gitleaks · bandit · pip-audit · bun audit · cargo audit · govulncheck"
  row "gate test"                       "every app's full suite  (= ctl test --all)"
  row "gate check"                      "the repo contract  (= ctl check)"
  row "gate build"                      "every image and bundle  (= ctl build)"
  row "gate e2e"                        "the browser suite on a throwaway stack  (= ctl test e2e)"
  row "gate-queue <verb>"                 "run a heavy command with the local fastgate pin or the legacy lid"
  row "gate clones [--all] [--max N]"   "by name · copy-pasted code (jscpd) — never in the ladder"
  row "gate fuzz [--time S]"            "by name · hypothesis · fast-check · cargo fuzz"
  row "gate perf"                       "by name · pytest-benchmark · k6 · cargo bench → logs/perf/"
  printf '\n%sConfiguration%s\n' "$C_B" "$C_RESET"
  row "setup"                           "create .env, generate declared credentials, create storage dirs, install toolchains + deps"
  row "setup env"                       "only .env, generated credentials and storage dirs — installs nothing"
  row "check"                           "the repo contract — layout, env contract, compose validity, brief"
  row "status"                          "config doctor (env · runtimes · deps · health · stack)"
  printf '\n%sWorktrees%s (work in the warm slot .worktrees/slot-<n> that create prints)\n' "$C_B" "$C_RESET"
  row "merge <branch> [--wait]"          "queue presubmit, the version step and fast-forward. Add --wait for the verdict"
  row "worktree create <name> [--from R]" "put a free slot on branch <name> and print its path"
  row "worktree list"                   "each slot: branch or free · clean or dirty · merged · builds · last use"
  row "worktree remove <name>"          "free the slot of a clean, merged branch; keep the branch and the builds"
  row "worktree trim [--days N] [--dry-run]" "delete Cargo outputs no build used for N days, in every slot"
  printf '\n%sReleases%s (published by the release workflows on GitHub after the CI gate passes)\n' "$C_B" "$C_RESET"
  row "release status"                  "each released part: its version here, its tag, whether the registry and GitHub have it"
  printf '%s-h/--help works on every command:  ctl <command> --help%s\n' "$C_DIM" "$C_RESET"
}

cmd="${1:-help}"; shift || true
# WORKTREE_ONLY, on unless 0, keeps the main tree for git, ctl up, ctl setup and ctl worktree: the verbs
# that write build outputs into a checkout refuse there (worktree_guard). setup is never guarded, because a new
# checkout must always be able to set itself up.
case "$cmd" in dev|test|gate|parity) source "$CTL_ROOT/scripts/worktree/_pool.sh"; worktree_guard "$cmd" "$@" ;; esac
case "$cmd" in
  # ── development ──────────────────────────────────────────
  # `dev` splits on the subverb: db = the data core alone; stop = the dev apps; anything else runs apps.
  dev)      case "${1:-}" in
              db)   shift; run dev/db       "$@" ;;
              stop) shift; run dev/dev-stop "$@" ;;
              *)    run dev/dev "$@" ;;
            esac ;;
  ps)       run dev/ps        "$@" ;;
  stop)     run dev/stop      "$@" ;;
  # ── test ─────────────────────────────────────────────────
  test)     if [[ -f $CTL_ROOT/.git ]] && ! wt_in_main_tree "$CTL_ROOT"; then
              run test/test --worktree-worker "$@"
            fi
            run test/test "$@" ;;
  parity)   run test/parity "$@" ;;
  # ── gates ────────────────────────────────────────────────
  # `ctl gate` (what the uncommitted changes reach), `--delta <base>`, `--all` or `all`, `static`,
  # `dynamic` and every gate flag run the ladder or a part of it (gate/all.sh), which refuses an
  # unknown flag by name; a rung name runs that rung's file; clones · fuzz · perf are gates run BY
  # NAME and never in the ladder. Any other name is an error.
  gate)     sub="${1:-}"
            case "$sub" in
              -h|--help) run gate/all --help ;;
              ""|-*|all|static|dynamic) run gate/all "$@" ;;
              lint|typecheck|dead|audit|test|check|build|e2e|clones|fuzz|perf) shift; run "gate/$sub" "$@" ;;
              *) err "unknown gate: $sub"; say "run ${C_B}ctl gate --help${C_RESET} for the rung list"; exit 1 ;;
            esac ;;
  gate-queue) run gate/gate-queue "$@" ;;
  # ── configuration ────────────────────────────────────────
  setup)    run config/setup  "$@" ;;   # `setup env` too: one worker, one env step
  check)    run config/check  "$@" ;;
  status)   run config/status "$@" ;;
  # ── worktrees ────────────────────────────────────────────
  merge)    run release/merge "$@" ;;
  worktree) run worktree/worktree "$@" ;;
  # ── releases ─────────────────────────────────────────────
  release)  sub="${1:-}"
            case "$sub" in
              status) shift; run release/status "$@" ;;
              ""|-h|--help) print_help release "what the release workflows on GitHub publish" 'release status [-h]' \
                $'Subcommands\n  status   each released part: its version here, its tag, and whether the registry and GitHub have it\n\nPublishing runs on GitHub, never here: a release workflow publishes a new version after the CI gate passes.' ;;
              *) err "unknown release subcommand: $sub"; say "run ${C_B}ctl release --help${C_RESET}"; exit 1 ;;
            esac ;;
  # ── meta ─────────────────────────────────────────────────
  help|-h|--help) ctl_help | help_wrap ;;
  *)        err "unknown command: $cmd"; say "run ${C_B}ctl --help${C_RESET} for the command list"; exit 1 ;;
esac
