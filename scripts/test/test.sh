#!/usr/bin/env bash
# test/test.sh — `ctl gate test`. Each app's own suite from its own folder, under the TESTING
# settings of .env. The apps are the rows of scripts/gate/_targets.sh. `e2e` is a separate target
# (test/e2e.sh) and is NOT part of the default run — it opens a throwaway stack.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/gate/_targets.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"

usage() { print_help "gate test" "Run the app test suites." \
'gate test [app…] [-q]
  ctl gate test <app> [-q] -- <filter>
  ctl gate test --changed [ref] [--dry-run] [-q]
  ctl gate test e2e [--keep]
  ctl gate test -h' \
"Targets  (no app or `all`: every suite below whose folder exists)
$(gate_target_help test)
  e2e           the browser suite against a throwaway stack (test/e2e.sh)

Tests by ecosystem and their name filters
  python          uv run pytest, with -k
  rust            cargo test for the workspace, including doctests. Filters use a test name substring.
  bun             bun run test; filters use bun test --test-name-pattern
  vitest          Bun rows marked vitest use the app's test script with --testNamePattern
  go              go test -race ./..., with -run

Give one app and one quoted filter after --. A filtered run must show a passing test to succeed.
With no app, the command takes the ladder lock. Named and changed runs can run alongside the ladder.

An app marked db in scripts/gate/_targets.sh runs against this run's own PostgreSQL, a throwaway
container migrated once; each such suite gets its own copy of the migrated database. Set
TEST_DATABASE_URL to use a database you migrated instead, such as a CI service.

An app marked db workers runs pytest on TEST_DB_WORKERS workers, whole files to a worker, and a
crashed worker fails the run. Above 1, each worker gets a PostgreSQL server of its own, and
TEST_DATABASE_URLS lists them in worker order. TEST_DB_WORKERS=1 runs the suite serially on one.

An app marked worker runs its own scripts/test/<name>.sh instead of the ecosystem's runner. Its
exit 3 means it could not run: the run names it, never counts it as a pass, and exits 3.

Options
  --changed [ref] select suites reached by uncommitted changes, or by changes since ref
  --dry-run       with --changed, list the selected targets
  -q, --quiet     show counts on success and full output on failure
  -h, --help      show this help

The TESTING section of .env sets the cores, the compiler jobs, the memory budget and the db test
workers; a value in the shell wins over .env. ctl gate --help lists the first three."; }

is_help "${1:-}" && { usage; exit 0; }
if [[ ${1:-} == e2e ]]; then
  shift
  if (( $# == 1 )) && is_help "$1"; then exec bash "$CTL_ROOT/scripts/test/e2e.sh" "$@"; fi
  (( $# == 0 )) || [[ $# == 1 && $1 == --keep ]] || die "use ctl gate test e2e [--keep]; a test name filter needs one named app"
  test_settings_init
  exec bash "$CTL_ROOT/scripts/test/e2e.sh" "$@"
fi

test_args=("$@")
names=() changed=0 ref="" dry=0 name_filter=""
while (( $# )); do
  case "$1" in
    --changed)
      (( ! changed )) || die "give --changed once"
      changed=1
      if (( $# > 1 )) && [[ $2 != -* ]]; then
        [[ -n $2 ]] || die "--changed needs a nonempty ref when one is given"
        ref=$2; shift
      fi ;;
    --dry-run) dry=1 ;;
    -h|--help) usage; exit 0 ;;
    --)
      [[ $# == 2 && -n $2 ]] || die "give one nonempty test name filter after --"
      name_filter=$2; break ;;
    -*) die "unknown flag $1 (see ctl gate test -h)" ;;
    *) names+=("$1") ;;
  esac
  shift
done
if [[ -n $name_filter ]]; then
  [[ ${#names[@]} == 1 && ${names[0]} != all && $changed == 0 ]] || die "a test name filter needs one named app"
  ! gate_target_marked "${names[0]}" worker || die "${names[0]} is marked worker: scripts/test/${names[0]}.sh runs its own suite and takes no test name filter"
fi
(( ! dry || changed )) || die "--dry-run needs --changed"
if (( changed )); then
  (( ${#names[@]} == 0 )) || die "--changed selects the test targets; give no app names"
  source "$CTL_ROOT/scripts/gate/_changed.sh"
  list_paths=""; (( ! dry )) || list_paths=all
  gate_changed_select "$ref" "$list_paths" --changed
  if (( ! CHANGED_FULL )); then
    read -r -a names <<< "$(gate_changed_targets test)"
    if (( ${#names[@]} == 0 )); then
      say "test targets: none"
      exit 0
    fi
  fi
fi
gate_target_select test "${names[@]}"
if (( changed )); then
  selected_names=()
  for row in "${GATE_SELECTED[@]}"; do selected_names+=("${row%% *}"); done
  say "test targets: ${selected_names[*]:-none}"
  if (( dry || ${#GATE_SELECTED[@]} == 0 )); then exit 0; fi
fi
# A row marked `workers` is a pytest suite that reads PostgreSQL; say so before anything starts. A row
# marked `worker` needs its own scripts/test/<name>.sh; a missing one stops the run before any suite.
worker_rows=0
for row in ${GATE_SELECTED[@]+"${GATE_SELECTED[@]}"}; do
  read -r name dir ecosystem <<< "$row"
  ! gate_target_marked "$name" worker || [[ -f $CTL_ROOT/scripts/test/$name.sh ]] \
    || die "scripts/gate/_targets.sh marks $name with worker, but scripts/test/$name.sh is missing"
  gate_target_marked "$name" workers || continue
  [[ $ecosystem == python ]] || die "scripts/gate/_targets.sh marks $name with workers; ctl gate test runs workers for pytest suites only (pytest-xdist)"
  gate_target_needs_db "$name" || die "scripts/gate/_targets.sh marks $name with workers but not db; workers are database test workers, so mark it db too"
  worker_rows=$(( worker_rows + 1 ))
done
test_settings_init
if [[ -z ${GATE_LID:-} ]]; then
  source "$CTL_ROOT/scripts/gate/_lock.sh"
  gate_lid_reexec "${BASH_SOURCE[0]}" "${test_args[@]}"
fi
if [[ $GATE_LID == bare ]]; then
  err "the Rust tests need the gate memory lid (systemd-run --user)"
  exit 3
fi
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
# TEST_DATABASE_URL is used as it is. A project whose DATA_SVCS has no postgres, as in a CTL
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

# Check the runner's own output because several runners exit zero for an empty match.
run_filtered_suite() (
  local evidence="$1" output result=0; shift
  output=$(mktemp) || die "could not capture the filtered test result"
  trap 'rm -f -- "$output"' EXIT
  NO_COLOR=1 FORCE_COLOR=0 with_suite_env "$@" >"$output" 2>&1 || result=$?
  cat -- "$output" || return 1
  if ! grep -Eq "$evidence" "$output"; then
    err "test name filter matched no passing test or the runner did not report one"
    return 1
  fi
  return "$result"
)

run_suite() {
  local ecosystem="$1" target="$2" evidence; shift 2
  if [[ -z $name_filter ]]; then with_suite_env "$@"; return; fi
  case "$ecosystem" in
    python)
      set -- "$@" --color=no "-k=$name_filter"
      evidence='^=*[[:blank:]]*[1-9][0-9]* passed([[:blank:],]|$)' ;;
    rust)
      if [[ $name_filter == -* ]]; then set -- "$@" -- -- "$name_filter"
      else set -- "$@" "$name_filter"; fi
      evidence='^test result: ok\. [1-9][0-9]* passed;' ;;
    bun)
      if gate_target_marked "$target" vitest; then
        set -- "$@" "--testNamePattern=$name_filter"
        evidence='^[[:blank:]]*Tests[[:blank:]]+[1-9][0-9]* passed'
      else
        set -- bun test "--test-name-pattern=$name_filter"
        evidence='^[[:blank:]]*[1-9][0-9]* pass[[:blank:]]*$'
      fi ;;
    go)
      set -- "$@" -count=1 -v -run "$name_filter"
      evidence='^--- PASS: (Test|Example|Fuzz)' ;;
  esac
  run_filtered_suite "$evidence" "$@"
}

rc=0 ran=0 empty=() not_run=()
# An app with no test file yet is named, not failed: pytest exits 5 and vitest exits 1 on an empty
# suite, which would turn the floor red on day one. The suite is found by its file names
# (test_*.py, *_test.py, *.test.*, *.spec.*); a suite under other names is skipped with the same
# warning, so keep the names. cargo test and go test pass an empty suite on their own.
has_tests() { [[ -n $name_filter || -n $(find "$1" -path '*/node_modules' -prune -o -path '*/e2e' -prune -o -path '*/.venv' -prune -o \( -name 'test_*.py' -o -name '*_test.py' -o -name '*.test.*' -o -name '*.spec.*' \) -print -quit 2>/dev/null) ]]; }
no_tests_yet() { warn "$1: no test file yet — nothing ran here"; empty+=("$1"); }
# run_worker <name> <dir> — a row marked `worker` runs scripts/test/<name>.sh, the one implementation
# the project's own verb for that suite runs too. Exit 0 passed. Exit 3 could not run, such as when an
# outside checkout it needs is not set: named, and never counted as a pass. Any other code failed.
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
            ( require_tools uv && cd "$dir" && run_suite "$ecosystem" "$name" uv run pytest "${pytest_args[@]}" ) || rc=1 ;;
    rust)   step "$dir (cargo test)"; need_database "$name"
            if ! require_tools cargo; then not_run+=("$name"); continue; fi
            # The Rust tests create private fixture homes and scratch directories.
            ( umask 077 && cd "$dir" && run_suite "$ecosystem" "$name" cargo test --workspace --locked --no-fail-fast ) || rc=1 ;;
    bun)    step "$dir (bun run test)"; has_tests "$dir" || { no_tests_yet "$dir"; continue; }; need_database "$name"
            ( require_tools bun && cd "$dir" && run_suite "$ecosystem" "$name" bun run test ) || rc=1 ;;
    # -race always: a data race is cheapest to find here. It needs cgo, so a machine without a
    # C compiler fails by name instead of skipping the race detector quietly.
    go)     step "$dir (go test -race)"; need_database "$name"; ( require_tools go && cd "$dir" && run_suite "$ecosystem" "$name" go test -race ./... ) || rc=1 ;;
    *)      die "scripts/gate/_targets.sh gives $name the ecosystem '$ecosystem'; ctl gate test knows python, rust, bun and go" ;;
  esac
  ran=$(( ran + 1 ))
done
# The closing line says what ran. "tests passed" is printed only when a suite executed; an empty
# run says so in its own words, because a green line over nothing is how a gate stops being read.
# A suite that could not run makes the whole run exit 3, so no caller can read it as a pass.
if (( rc != 0 )); then err "tests failed"; (( ${#not_run[@]} )) && err "could not run either: ${not_run[*]} (named above)"
elif (( ${#not_run[@]} )); then
  err "could not run: ${not_run[*]} — nothing was proved there (named above); $ran other suite(s) passed"; rc=3
elif (( ran == 0 )); then warn "no suite ran — nothing proved; the rung passes until the first test lands"
else ok "tests passed — $ran suite(s) ran"; (( ${#empty[@]} )) && warn "no test file yet in: ${empty[*]}"; fi
exit $rc
