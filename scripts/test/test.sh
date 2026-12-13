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
  rust            cargo test for the workspace, including doctests. Filters use a test name substring.

Give one app and one quoted filter after --. A filtered run must show a passing test to succeed.
With no app, the command takes the ladder lock. Named and changed runs can run alongside the ladder.

Options
  --changed [ref] select suites reached by uncommitted changes, or by changes since ref
  --dry-run       with --changed, list the selected targets
  -q, --quiet     show counts on success and full output on failure
  -h, --help      show this help

The TESTING section of .env sets the cores, the compiler jobs and the memory budget; a value in the
shell wins over .env. ctl gate --help lists them."; }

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
test_settings_init
if [[ -z ${GATE_LID:-} ]]; then
  source "$CTL_ROOT/scripts/gate/_lock.sh"
  gate_lid_reexec "${BASH_SOURCE[0]}" "${test_args[@]}"
fi
if [[ $GATE_LID == bare ]]; then
  err "the Rust tests need the gate memory lid (systemd-run --user)"
  exit 3
fi

# Check the runner's own output because cargo test exits zero for an empty match.
run_filtered_suite() (
  local evidence="$1" output result=0; shift
  output=$(mktemp) || die "could not capture the filtered test result"
  trap 'rm -f -- "$output"' EXIT
  NO_COLOR=1 FORCE_COLOR=0 "$@" >"$output" 2>&1 || result=$?
  cat -- "$output" || return 1
  if ! grep -Eq "$evidence" "$output"; then
    err "test name filter matched no passing test or the runner did not report one"
    return 1
  fi
  return "$result"
)

# run_suite <cargo test command…> — run it, narrowed to the name filter when one was given
run_suite() {
  if [[ -z $name_filter ]]; then "$@"; return; fi
  if [[ $name_filter == -* ]]; then set -- "$@" -- -- "$name_filter"
  else set -- "$@" "$name_filter"; fi
  run_filtered_suite '^test result: ok\. [1-9][0-9]* passed;' "$@"
}

rc=0 ran=0 not_run=()
for row in ${GATE_SELECTED[@]+"${GATE_SELECTED[@]}"}; do
  read -r name dir ecosystem <<< "$row"
  case "$ecosystem" in
    rust)   step "$dir (cargo test)"
            if ! require_tools cargo; then not_run+=("$name"); continue; fi
            # The Rust tests create private fixture homes and scratch directories.
            ( umask 077 && cd "$dir" && run_suite cargo test --workspace --locked --no-fail-fast ) || rc=1 ;;
    *)      die "scripts/gate/_targets.sh gives $name the ecosystem '$ecosystem'; ctl gate test knows rust only" ;;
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
else ok "tests passed — $ran suite(s) ran"; fi
exit $rc
