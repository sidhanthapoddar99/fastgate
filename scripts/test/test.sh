#!/usr/bin/env bash
# test/test.sh — `ctl test [--all] [target…]`. Each app's own suite from its own folder, under the TESTING
# settings of .env. The apps are the rows of scripts/gate/_targets.sh.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/gate/_targets.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"
source "$CTL_ROOT/scripts/gate/_schedule.sh"
source "$CTL_ROOT/scripts/gate/_batch.sh"
source "$CTL_ROOT/scripts/gate/_lanes.sh"
source "$CTL_ROOT/scripts/gate/_rust-width.sh"

usage() { print_help "test" "Run test suites across the apps." \
  "test [--all] [$(gate_target_names test)]… [-h]" \
"In a worktree, a compatible active pin runs the fastgate tests selected by presubmit:
the changed Cargo packages' own tests and CLI smoke cases, since the merge base with main.
With target names, only those suites run. --all runs full suites, including Cargo doctests.

Targets  (--all with no target: every suite below whose folder exists)
$(gate_target_help test)

What runs, per ecosystem
  python          uv run pytest   (database: the migration round-trip)
  rust            fastgate's runner for fastgate with a compatible active pin, otherwise cargo test
  bun             bun run test
  go              go test -race ./...

An app marked db in scripts/gate/_targets.sh runs against this run's own PostgreSQL, a throwaway
container migrated once; each such suite gets its own copy of the migrated database. Set
TEST_DATABASE_URL to use a database you migrated instead, such as a CI service.

An app marked db workers runs pytest on TEST_DB_WORKERS workers, whole files to a worker, and a
crashed worker fails the run. Above 1, each worker gets a PostgreSQL server of its own, and
TEST_DATABASE_URLS lists them in worker order. TEST_DB_WORKERS=1 runs the suite serially on one.

Options
  --all           run the full suites
  -h, --help      show this help

The TESTING section of .env sets the cores, compiler jobs, memory budget and db test workers.
A capable verified pin runs the native test lane. An older pin or GATE_NATIVE=0 runs full suites through CTL.
TEST_RESULTS_CACHE=1 opts branch tests into the pinned Cargo results cache on the compatibility route.
A value in the shell wins over .env. ctl gate --help lists the resource settings."; }

FG_GATE_ARGS=("$@")
worker=0 full=0
if [[ ${1:-} == --worktree-worker ]]; then worker=1; shift; fi
is_help "${1:-}" && { usage; exit 0; }
names=()
while (( $# )); do case "$1" in
  --all) full=1 ;;
  -*) die "unknown flag $1 (see ctl test -h)" ;;
  *)  names+=("$1") ;;
esac; shift; done
if [[ ${#names[@]} == 1 && ${names[0]} == all ]]; then full=1; names=(); fi
gate_target_select test ${names[@]+"${names[@]}"}
# A row marked `workers` is a pytest suite that reads PostgreSQL; say so before anything starts.
worker_rows=0
for row in ${GATE_SELECTED[@]+"${GATE_SELECTED[@]}"}; do
  read -r name dir ecosystem <<< "$row"
  gate_target_marked "$name" workers || continue
  [[ $ecosystem == python ]] || die "scripts/gate/_targets.sh marks $name with workers; ctl test runs workers for pytest suites only (pytest-xdist)"
  gate_target_needs_db "$name" || die "scripts/gate/_targets.sh marks $name with workers but not db; workers are database test workers, so mark it db too"
  worker_rows=$(( worker_rows + 1 ))
done
test_settings_prepare
if [[ -f $CTL_ROOT/fastgate.toml ]]; then
  source "$CTL_ROOT/scripts/gate/_queue-mode.sh"
  source "$CTL_ROOT/scripts/gate/_queue-legacy.sh"
  source "$CTL_ROOT/scripts/gate/_queue-lock.sh"
  source "$CTL_ROOT/scripts/gate/_lock.sh"
  source "$CTL_ROOT/scripts/gate/_queue-native.sh"
  if fg_gate_native_requested &&
     [[ -z ${TEST_BUILD_JOBS:-}${FG_CTL_QUEUE_SESSION:-}${FG_CTL_LEGACY:-}${GATE_LID:-} ]]; then
    native_rc=125
    native_args=() native_contracts=() native_capable=1
    selected=0
    if (( worker && ! full )) &&
       [[ ${#names[@]} == 0 || " ${names[*]} " == *" fastgate "* ]]; then
      base=$(git --no-replace-objects merge-base refs/heads/main HEAD) || {
        err "cannot find the merge base with local main for worker tests"
        exit 3
      }
      selected=1
      native_args+=(--test-presubmit "$base" --no-cache)
    elif (( ${#names[@]} == 0 )); then
      native_args+=(--test-all)
    fi
    for row in "${GATE_SELECTED[@]}"; do
      read -r name dir ecosystem <<< "$row"
      if (( selected && ${#names[@]} == 0 )) && [[ $name != fastgate ]]; then continue; fi
      if ! contract=$(fg_gate_native_contract "$name" "$dir" "$ecosystem"); then
        native_capable=0
        break
      fi
      if (( selected || ${#names[@]} != 0 )); then native_args+=(--test-target "$name"); fi
      native_contracts+=(--require-test-target "$contract")
    done
    if (( native_capable )); then
      native_rc=0
      fg_gate_native_ladder "${native_args[@]}" "${native_contracts[@]}" || native_rc=$?
    fi
    (( native_rc == 125 )) || exit "$native_rc"
  fi
  fg_gate_native_fallback
fi
fg_gate_worker_ready test "${BASH_SOURCE[0]}" "${FG_GATE_ARGS[@]}"
unset FG_CTL_RUST_WIDTH_PLAN FG_CTL_RUST_WIDTH_MAX
has_postgres() { [[ " ${DATA_SVCS[*]} " == *" postgres "* ]]; }
# One worker prints nothing, so a serial run reads as it always did.
(( worker_rows == 0 || TEST_DB_WORKERS == 1 )) || ! has_postgres || say "· $TEST_DB_WORKERS db test workers ($TEST_DB_WORKERS_WORDS)"
# suite_workers <name> — the test workers of the suite: TEST_DB_WORKERS for a row marked `workers`
# in a project with postgres in its data core, else 1.
suite_workers() {
  if gate_target_marked "$1" workers && has_postgres; then printf '%s\n' "$TEST_DB_WORKERS"; else echo 1; fi
}
# need_database <name> — fill suite_env, the settings a suite runs with. A suite marked `db` in
# _targets.sh gets its own copy of the run's throwaway database (test/_test-database.sh), which starts
# with the first such suite and goes when the run ends. With a `workers` suite selected and more than
# one worker, the run starts one server per worker, and that suite gets its copy on each. A caller's
# TEST_DATABASE_URL is used as it is. A project whose DATA_SVCS has no postgres, as in a ctl test
# fixture, starts none.
suite_env=()
need_database() {
  suite_env=()
  gate_target_needs_db "$1" && has_postgres || return 0
  if [[ -n ${TEST_DATABASE_URL:-} ]]; then suite_env=("DATABASE_URL=$TEST_DATABASE_URL"); return 0; fi
  if ! declare -F test_database_start >/dev/null; then
    source "$CTL_ROOT/scripts/common/_process.sh"; source "$CTL_ROOT/scripts/test/_test-database.sh"
    trap test_database_stop EXIT
    if (( worker_rows )); then test_database_start "$TEST_DB_WORKERS"; else test_database_start; fi
  fi
  mapfile -t suite_env < <(test_database_for "$1" "$(suite_workers "$1")")
  (( ${#suite_env[@]} )) || die "no test database settings for the $1 suite"
}
# set_pytest_args <name> — fill pytest_args, the pytest-xdist flags of a suite on more than one
# worker: whole files to a worker, so a module's fixtures stay in one process, and no restart, so a
# crashed worker fails the run. One worker gets none, so a serial run is a plain pytest.
pytest_args=()
set_pytest_args() {
  local workers; workers=$(suite_workers "$1"); pytest_args=()
  (( workers == 1 )) || pytest_args=(-n "$workers" --dist loadfile --max-worker-restart 0)
}
# with_suite_env <command…> — run the command with suite_env exported. Call it inside the suite's
# subshell, so the next suite starts without them.
with_suite_env() { local setting; for setting in ${suite_env[@]+"${suite_env[@]}"}; do export "$setting"; done; "$@"; }
rc=0 ran=0 empty=() not_run=()
# An app with no test file yet is named, not failed: pytest exits 5 and vitest exits 1 on an empty
# suite, which would turn the floor red on day one. The suite is found by its file names
# (test_*.py, *_test.py, *.test.*, *.spec.*); a suite under other names is skipped with the same
# warning, so keep the names. cargo test and go test pass an empty suite on their own.
has_tests() { [[ -n $(find "$1" -path '*/node_modules' -prune -o -path '*/e2e' -prune -o -path '*/.venv' -prune -o \( -name 'test_*.py' -o -name '*_test.py' -o -name '*.test.*' -o -name '*.spec.*' \) -print -quit 2>/dev/null) ]]; }
no_tests_yet() { warn "$1: no test file yet — nothing ran here"; empty+=("$1"); }
# Execute the same suite in serial and parallel plans. Worker rows preserve
# their documented status 3, and the native Rust runner can also be unjudged.
run_test_row() {
  local name dir ecosystem
  read -r name dir ecosystem <<< "$1"
  if gate_target_marked "$name" worker; then
    step "$dir (scripts/test/$name.sh)"
    if [[ -n ${FG_GATE_THREADS:-} && -n ${FG_GATE_MEMORY:-} ]]; then
      FG_CTL_WORKER_THREADS=$FG_GATE_THREADS FG_CTL_WORKER_MEMORY=$FG_GATE_MEMORY \
        fg_lane_run "${FG_CTL_LANE_MARKER:-}" bash "$CTL_ROOT/scripts/test/$name.sh"
    else bash "$CTL_ROOT/scripts/test/$name.sh"; fi
    return
  fi
  need_database "$name"
  case "$ecosystem" in
    python) step "$dir (pytest)"; set_pytest_args "$name"
            ( require_tools uv && cd "$dir" && with_suite_env uv run pytest ${pytest_args[@]+"${pytest_args[@]}"} ) ;;
    rust)   step "$dir (Rust tests)"
            ( require_tools cargo && cd "$dir" && with_suite_env fg_gate_rust_test "$name" ) ;;
    bun)    step "$dir (bun run test)"
            ( require_tools bun && cd "$dir" && with_suite_env bun run test ) ;;
    # The race detector requires cgo and a working C compiler.
    go)     step "$dir (go test -race)"
            ( require_tools go && cd "$dir" && with_suite_env go test -race ./... ) ;;
    *)      die "scripts/gate/_targets.sh gives $name the ecosystem '$ecosystem'; ctl test knows python, rust, bun and go" ;;
  esac
}

suite_result() {
  local name=$1 code=$2 took=$3
  case $code in
    0) ok "test $name green — ${took}s"; ran=$(( ran + 1 )) ;;
    3) err "test $name could NOT RUN — ${took}s"; not_run+=("$name") ;;
    *) err "test $name is RED (exit $code) — ${took}s"; rc=1 ;;
  esac
}

run_serial_suites() {
  local row name dir ecosystem code started
  for row in "${GATE_SELECTED[@]}"; do
    read -r name dir ecosystem <<< "$row"
    if ! gate_target_marked "$name" worker && [[ $ecosystem == python || $ecosystem == bun ]] &&
       ! has_tests "$dir"; then
      no_tests_yet "$dir"
      continue
    fi
    code=0 started=$SECONDS
    run_test_row "$row" || code=$?
    suite_result "$name" "$code" "$(( SECONDS - started ))"
  done
}

plan_parallel_suites() {
  local row name binary rust=0 parity=0 wrapper=0
  for row in "${GATE_SELECTED[@]}"; do
    read -r name _ <<< "$row"
    gate_target_needs_db "$name" && return 1
    case "$name" in
      fastgate) rust=1 ;;
      parity) parity=1 ;;
      gate-queue) wrapper=1 ;;
      *) return 1 ;;
    esac
  done
  (( rust )) || return 1
  FG_RUST_ADAPTIVE=0
  if [[ -n ${FG_CTL_LADDER_DIR:-} ]] &&
      binary=$(fg_gate_native_binary) && fg_gate_native_capacity "$binary"; then
    FG_RUST_ADAPTIVE=1
  fi
  fg_gate_suite_plan "$parity" "$wrapper" "$FG_RUST_ADAPTIVE"
}

run_suite_in_lane() {
  fg_gate_narrow_worker || fg_queue_unavailable "the test worker's budget exceeds its grant"
  run_test_row "$1"
}

run_rust_lane() {
  local FG_CTL_RUST_WIDTH_PLAN="" FG_CTL_RUST_WIDTH_MAX=""
  if [[ -n ${FG_RUST_PLAN:-} ]]; then
    if (( FG_RUST_ADAPTIVE )); then
      fg_rust_budget_now || fg_queue_unavailable "could not size the Rust lane"
      export FG_CTL_RUST_WIDTH_PLAN=$FG_RUST_PLAN FG_CTL_RUST_WIDTH_MAX=$FG_RUST_MAX
    else
      fg_rust_lane_budget || fg_queue_unavailable "could not size the Rust lane"
    fi
    fg_queue_verify_inner
    say "· test fastgate: $FG_CTL_WORKER_THREADS worker slot(s), $FG_CTL_WORKER_MEMORY MiB currently available"
  fi
  run_suite_in_lane "$1"
}

run_parallel_suites() {
  local row name threads memory marker rust_row FG_RUST_PLAN="" FG_RUST_MAX=""
  fg_batch_open || die "cannot create test worker logs"
  fg_rust_width_plan || FG_RUST_PLAN=""
  for row in "${GATE_SELECTED[@]}"; do
    read -r name _ <<< "$row"
    case $name in
      fastgate) rust_row=$row; continue ;;
      parity) threads=$PARITY_LANE_THREADS memory=$PARITY_LANE_MEMORY ;;
      gate-queue) threads=1 memory=$WRAPPER_LANE_MEMORY ;;
    esac
    say "· test $name: $threads worker slot(s), $memory MiB planned"
    marker=""
    if [[ -n $FG_RUST_PLAN ]]; then marker="$FG_BATCH_DIR/$name.retired"; fi
    FG_CTL_WORKER_THREADS=$threads FG_CTL_WORKER_MEMORY=$memory \
      FG_CTL_LANE_MARKER=$marker \
      fg_batch_start "$name" run_suite_in_lane "$row"
  done
  FG_CTL_WORKER_THREADS=$RUST_LANE_THREADS FG_CTL_WORKER_MEMORY=$RUST_LANE_MEMORY \
    fg_batch_start fastgate run_rust_lane "$rust_row"
  for row in "${GATE_SELECTED[@]}"; do
    read -r name _ <<< "$row"
    fg_batch_collect "$name"
    suite_result "$name" "$FG_BATCH_RC" "$FG_BATCH_TOOK"
  done
}

if [[ -z ${FG_GATE_THREADS:-} ]]; then fg_gate_limits || die "cannot read the test worker's resource budget"; fi
if [[ $FG_GATE_ROUTE == queued ]] && plan_parallel_suites; then
  run_parallel_suites
else
  run_serial_suites
fi
# The closing line says what ran. "tests passed" is printed only when a suite executed; an empty
# run says so in its own words, because a green line over nothing is how a gate stops being read.
# A suite that could not run makes the whole run exit 3, so no caller can read it as a pass.
if (( rc != 0 )); then err "tests failed"
elif (( ${#not_run[@]} )); then
  err "could not run: ${not_run[*]} — nothing was proved there (named above); $ran other suite(s) passed"; rc=3
elif (( ran == 0 )); then warn "no suite ran — nothing proved; the rung passes until the first test lands"
else ok "tests passed — $ran suite(s) ran"; (( ${#empty[@]} )) && warn "no test file yet in: ${empty[*]}"; fi
exit $rc
