#!/usr/bin/env bash
# test/test.sh — `ctl test` and `ctl gate test`. The installed fastgate runs each app's suite, so this
# repo is tested by the last release of the program it builds. The apps are the rows of
# scripts/gate/_targets.sh, and the boundaries in .fastgate/ say which of their tests an edit reaches.
#
# --only and --skip run Cargo instead, under the TESTING settings of .env and the gate's memory lid:
# fastgate has no filter that leaves tests out, and the release workflow, whose shards use these two,
# must judge a release with no help from an earlier one.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/gate/_targets.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"

usage() { print_help "gate test" "Run the app test suites." \
'gate test [app…] [-q]
  ctl gate test <app> [-q] -- <filter>
  ctl gate test --changed [ref] [--dry-run] [-q]
  ctl gate test [app…] (--only <filter> | --skip <filter>)… [-q]
  ctl gate test -h' \
"Targets  (no app or 'all': every suite below whose folder exists)
$(gate_target_help test)

Tests by ecosystem and their name filters
  rust            fastgate run, including doctests: a target whose files did not change since its
                  last pass answers from that pass. Filters use a test name substring.

Give one app and one quoted filter after --. A filter that matches no test fails.
fastgate's own queue shares the machine between runs, so a run never waits for the ladder.
fastgate run does the same without ctl, and fastgate run --no-cache starts every test again.

Options
  --changed [ref] select suites reached by uncommitted changes, or by changes since ref
  --dry-run       with --changed, list the selected targets
  --only FILTER   with cargo test: run only the tests whose names hold FILTER, in every test program
                  and doctest of each suite; give it again to add a filter
  --skip FILTER   leave out the tests whose names hold FILTER; give it again to leave out more. The
                  release workflow cuts the test rung into parts with these two
  -q, --quiet     show counts on success and full output on failure
  -h, --help      show this help

The TESTING section of .env sets the cores, the compiler jobs and the memory budget of --only and
--skip; a value in the shell wins over .env. ctl gate --help lists them. fastgate takes its share of
the machine from its own queue: fastgate config show lists what sets it."; }

is_help "${1:-}" && { usage; exit 0; }
test_args=("$@")
names=() changed=0 ref="" dry=0 name_filter="" only=() skip=()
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
    --only|--skip)
      [[ -n ${2:-} && $2 != -* ]] || die "$1 needs a test name filter that does not start with -"
      if [[ $1 == --only ]]; then only+=("$2"); else skip+=("$2"); fi
      shift ;;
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
if (( ${#only[@]} + ${#skip[@]} )); then
  [[ -z $name_filter && $changed == 0 ]] || die "--only and --skip narrow every suite; give no -- filter and no --changed"
fi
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
use_cargo=$(( ${#only[@]} + ${#skip[@]} > 0 ))
if (( use_cargo )); then
  test_settings_init
  if [[ -z ${GATE_LID:-} ]]; then
    source "$CTL_ROOT/scripts/gate/_lock.sh"
    gate_lid_reexec "${BASH_SOURCE[0]}" "${test_args[@]}"
  fi
  if [[ $GATE_LID == bare ]]; then
    err "the Rust tests need the gate memory lid (systemd-run --user)"
    exit 3
  fi
fi

FASTGATE_INSTALL='curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh'

# run_fastgate — the suite through the installed fastgate, every case even after a failure. Returns
# fastgate's own exit code, and 3 when it is not installed, because then nothing ran.
run_fastgate() {
  local args=(run --no-fail-fast)
  if ! command -v fastgate >/dev/null 2>&1; then
    err "fastgate is not installed, and it runs this repo's tests — install the latest release: $FASTGATE_INSTALL"
    return 3
  fi
  [[ -z $name_filter ]] || args+=("--filter=$name_filter")
  fastgate "${args[@]}"
}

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

# run_cargo — cargo test narrowed to --only and --skip. libtest runs a test whose name holds one of
# the --only filters, or any test when there is none, and leaves out every test whose name holds a
# --skip filter, in each test program and doctest.
run_cargo() {
  local filter args=()
  for filter in ${skip[@]+"${skip[@]}"}; do args+=(--skip "$filter"); done
  run_filtered_suite '^test result: ok\. [1-9][0-9]* passed;' \
    cargo test --workspace --locked --no-fail-fast -- ${only[@]+"${only[@]}"} ${args[@]+"${args[@]}"}
}

rc=0 ran=0 not_run=()
for row in ${GATE_SELECTED[@]+"${GATE_SELECTED[@]}"}; do
  read -r name dir ecosystem <<< "$row"
  case "$ecosystem" in
    rust)   suite=0
            if (( use_cargo )); then
              step "$dir (cargo test)"
              if ! require_tools cargo; then not_run+=("$name"); continue; fi
              # The Rust tests create private fixture homes and scratch directories.
              ( umask 077 && cd "$dir" && run_cargo ) || suite=$?
            else
              step "$dir (fastgate run)"
              run_fastgate || suite=$?
            fi
            case $suite in
              0) ;;
              3) not_run+=("$name"); continue ;;
              *) rc=1 ;;
            esac ;;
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
elif (( ran == 0 && ${#only[@]} + ${#skip[@]} )); then
  err "no suite ran, so the filtered run proved nothing"; rc=3
elif (( ran == 0 )); then warn "no suite ran — nothing proved; the rung passes until the first test lands"
else ok "tests passed — $ran suite(s) ran"; fi
exit $rc
