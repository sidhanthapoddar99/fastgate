#!/usr/bin/env bash
# test/test.sh — `ctl test [target…]`. Each app's own suite from its own folder, under the TESTING
# settings of .env. The apps are the rows of scripts/gate/_targets.sh.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/gate/_targets.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"

usage() { print_help "test" "Run test suites across the apps." \
  "test [$(gate_target_names test)]… [-h]" \
"Targets  (none: every suite below whose folder exists)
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
  -h, --help      show this help

The TESTING section of .env sets the cores, compiler jobs, memory budget and db test workers.
TEST_RESULTS_CACHE=1 opts branch tests into the pinned Cargo results cache when available.
A value in the shell wins over .env. ctl gate --help lists the resource settings."; }

FG_GATE_ARGS=("$@")
is_help "${1:-}" && { usage; exit 0; }
names=()
while (( $# )); do case "$1" in
  -*) die "unknown flag $1 (see ctl test -h)" ;;
  *)  names+=("$1") ;;
esac; shift; done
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
fg_gate_worker test "${BASH_SOURCE[0]}" "${FG_GATE_ARGS[@]}"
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
# run_worker <name> <dir> — a row marked `worker` runs scripts/test/<name>.sh, the one implementation
# `ctl <name>` runs too. Exit 3 means it could not run: named, and never counted as a pass.
run_worker() {
  local code=0
  step "$2 (scripts/test/$1.sh)"
  bash "$CTL_ROOT/scripts/test/$1.sh" || code=$?
  case $code in
    0) ran=$(( ran + 1 )) ;;
    3) not_run+=("$1") ;;
    *) rc=1 ;;
  esac
}
for row in ${GATE_SELECTED[@]+"${GATE_SELECTED[@]}"}; do
  read -r name dir ecosystem <<< "$row"
  if gate_target_marked "$name" worker; then run_worker "$name" "$dir"; continue; fi
  case "$ecosystem" in
    python) step "$dir (pytest)";      has_tests "$dir" || { no_tests_yet "$dir"; continue; }; need_database "$name"
            set_pytest_args "$name"
            ( require_tools uv && cd "$dir" && with_suite_env uv run pytest ${pytest_args[@]+"${pytest_args[@]}"} ) || rc=1 ;;
    rust)   step "$dir (Rust tests)";  need_database "$name"; ( require_tools cargo && cd "$dir" && with_suite_env fg_gate_rust_test "$name" ) || rc=1 ;;
    bun)    step "$dir (bun run test)"; has_tests "$dir" || { no_tests_yet "$dir"; continue; }; need_database "$name"
            ( require_tools bun && cd "$dir" && with_suite_env bun run test ) || rc=1 ;;
    # -race always: a data race is cheapest to find here. It needs cgo, so a machine without a
    # C compiler fails by name instead of skipping the race detector quietly.
    go)     step "$dir (go test -race)"; need_database "$name"; ( require_tools go && cd "$dir" && with_suite_env go test -race ./... ) || rc=1 ;;
    *)      die "scripts/gate/_targets.sh gives $name the ecosystem '$ecosystem'; ctl test knows python, rust, bun and go" ;;
  esac
  ran=$(( ran + 1 ))
done
# The closing line says what ran. "tests passed" is printed only when a suite executed; an empty
# run says so in its own words, because a green line over nothing is how a gate stops being read.
# A suite that could not run makes the whole run exit 3, so no caller can read it as a pass.
if (( rc != 0 )); then err "tests failed"
elif (( ${#not_run[@]} )); then
  err "could not run: ${not_run[*]} — nothing was proved there (named above); $ran other suite(s) passed"; rc=3
elif (( ran == 0 )); then warn "no suite ran — nothing proved; the rung passes until the first test lands"
else ok "tests passed — $ran suite(s) ran"; (( ${#empty[@]} )) && warn "no test file yet in: ${empty[*]}"; fi
exit $rc
