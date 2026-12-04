#!/usr/bin/env bash
# test/parity.sh — `ctl parity [filter]`. The Studio parity harness in tools/parity/: fastgate's
# selection against Studio's own scripts/common/targets.sh, under the TESTING settings of .env. The
# gate's parity row runs it as its test rung. FASTGATE_PARITY_STUDIO in .env names the checkout; with
# none it exits 3, "skipped: no Studio checkout", because a parity check that could not run never
# passes, and CI has no Studio.
set -euo pipefail
if [[ -n ${FG_LANDING_POSTSUBMIT_DIR:-} && -n ${FG_CTL_QUEUE_SESSION:-} ]]; then
  source "$CTL_ROOT/scripts/common/_lib.sh"
else
  source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"
fi
cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"

usage() { print_help "parity" "Compare fastgate's selection and lint findings with Studio's own." \
  "parity [filter] [-h]" \
"Checks  (tools/parity/tests/: parity.rs holds checks 1 to 3, git_fixtures.rs check 4,
         faults.rs the lint and typecheck findings, check_parity.rs their selection,
         testcode_inventory.rs and
         testcode_shared.rs the test-code reports; mutations.rs proves a wrong port fails,
         port.rs checks Studio's file on its own)
  check_1   every tracked file of the Studio checkout alone
  check_2   a path for each targets.sh case arm with a star that only that arm decides,
            and each literal arm as a path of its own
  check_3   200 first-parent commits of Studio main, each against its parent
  check_4   git fixtures: a rename, a deletion, ignored untracked files, a clean tree,
            documentation only, and a project below the git root
  *_finds_what_studios_*
            one per tool (Ruff, mypy, oxlint, oxfmt, tsc): a scratch copy of one Studio unit,
            clean and then with planted faults, checked by Studio's own command and by
            fastgate, which must agree on the verdict, and fastgate must report findings
            written out by hand from the tool's output
  each_check_rung_selects_the_units_studio_checks
            Studio's CHECK_UNITS as fastgate check units: for one changed file per owner, pairs
            of them, a path no rule owns and the full run, each lint and typecheck plan holds the
            units Studio's check_select checks; only explained extras are allowed
  a_wrong_mapping_is_seen
            the same comparison with platform-api's mapping dropped must differ
  studios_tests_through_the_test_code_rules
            Studio's recognized test declarations by language, vendored and generated code
            apart, each rule's count, partly parsed files and a sample on either side of the
            length limit, in tools/parity/target/parity/testcode-studio.md
  studios_waits_through_the_test_code_rules
            Studio's fixed sleeps and real-clock assertions by language, those a fake clock
            already makes free, and the costliest by literal duration, in
            tools/parity/target/parity/testcode-waits-studio.md; fails unless it finds the
            85-second deadline case
  studios_shared_state_through_the_test_code_rules
            Studio's fixed ports, fixed paths, unrestored environment changes and fixed
            database names by language, the worst ten and every finding, in
            tools/parity/target/parity/testcode-shared-studio.md

A filter runs the tests whose names contain it, as cargo test does, and lists them first; a
filter that matches no test fails, because a run of nothing proves nothing.

Each check fails on a target Studio selects that fastgate does not, and on an extra target with
no accepted explanation in tools/parity/src/explained.rs. Reports: tools/parity/target/parity/.

Settings
  FASTGATE_PARITY_STUDIO   in .env: the Studio checkout with a fastgate.toml, as an absolute path.
                           Only read-only git commands run there; the lint checks run Studio's
                           tools in a scratch copy that links its node_modules and .venv folders.
                           A value in the shell wins.

Exit codes
  0   every check passed
  1   a check failed, or the harness did not build
  3   no Studio checkout or incomplete selection receipt"; }

parity_timed() {
  local phase=$1 start=$SECONDS status=0
  shift
  "$@" || status=$?
  say "· parity $phase finished in $(( SECONDS - start ))s (exit $status)"
  return "$status"
}

parity_nextest() {
  local workers=$1 config="$parity_status/nextest.toml" status=0
  # Large tests fan out internally. Reserve their workers in the same schedule as the other tests.
  export FASTGATE_PARITY_CASE_THREADS=$(( (workers + 2) / 3 ))
  cat >"$config" <<EOF || return
[[profile.default.overrides]]
filter = '''
  (binary(=parity) & test(=check_1_every_tracked_file_alone))
    | (binary(=check_parity) & (test(=each_check_rung_selects_the_units_studio_checks) | test(=a_wrong_mapping_is_seen)))
    | binary(=faults) | binary(=testcode_inventory) | binary(=testcode_shared)
'''
threads-required = $FASTGATE_PARITY_CASE_THREADS
priority = 100
EOF
  if [[ -n ${FG_LANDING_POSTSUBMIT_DIR:-} ]]; then
    parity_postsubmit "$config"
    return
  fi
  parity_timed "unit and integration tests" cargo-nextest nextest run --locked \
    --config-file "$config" --user-config-file none --profile default --ignore-default-filter \
    --test-threads "$workers" --retries 0 --no-fail-fast --no-tests fail \
    --no-input-handler --success-output immediate || status=1
  # Nextest runs the test binaries. Cargo still owns the rustdoc pass.
  parity_timed "doctests" cargo test --locked --doc -- --nocapture || status=1
  return "$status"
}

parity_postsubmit() {
  local config=$1 status=0 docs=0 dir=$FG_LANDING_POSTSUBMIT_DIR
  [[ $FG_GATE_ROUTE == queued && -n ${FG_CTL_QUEUE_SESSION:-} ]] || return 3
  source "$dir/driver.sh"
  parity_timed "unit and integration tests" fg_postsubmit_nextest parity --config-file "$config" || status=$?
  (( status <= 1 )) || return 3
  printf '%s\n' "$status" > "$dir/parity.exit" || return 3
  if [[ ! -f $dir/parity.request.json ]]; then
    parity_timed "doctests" fg_postsubmit_doctests parity-docs || docs=$?
    (( docs <= 1 )) || return 3
  fi
  (( status == 0 && docs == 0 ))
}

FG_GATE_ARGS=("$@")
is_help "${1:-}" && { usage; exit 0; }
native=0
if [[ ${1:-} == --gate-payload ]]; then
  (( $# == 1 )) || die "the native parity payload takes no arguments"
  native=1
  shift
fi
filter=()
while (( $# )); do case "$1" in
  -*) die "unknown flag $1 (see ctl parity -h)" ;;
  *)  (( ${#filter[@]} == 0 )) || die "give one filter at most"; filter=("$1") ;;
esac; shift; done
if (( native )); then
  source "$CTL_ROOT/scripts/gate/_queue-native.sh"
  fg_gate_payload
else
  fg_gate_worker parity "${BASH_SOURCE[0]}" "${FG_GATE_ARGS[@]}"
fi
if [[ -z ${FASTGATE_PARITY_STUDIO:-} ]]; then
  warn "skipped: no Studio checkout — set FASTGATE_PARITY_STUDIO in .env (see .env.template); nothing was compared"
  exit 3
fi
[[ -f $FASTGATE_PARITY_STUDIO/fastgate.toml && -f $FASTGATE_PARITY_STUDIO/scripts/common/targets.sh ]] \
  || die "FASTGATE_PARITY_STUDIO is $FASTGATE_PARITY_STUDIO, which is no Studio checkout with a fastgate.toml"
export FASTGATE_PARITY_STUDIO
if [[ -n ${FG_LANDING_POSTSUBMIT_DIR:-} ]]; then
  [[ $FASTGATE_PARITY_STUDIO == /* && $FG_GATE_ROUTE == queued && -n ${FG_CTL_QUEUE_SESSION:-} ]] || exit 3
  printf '%s' "$FASTGATE_PARITY_STUDIO" > "$FG_LANDING_POSTSUBMIT_DIR/parity.oracle" || exit 3
fi
require_tools cargo bash git perl
workers=${RUST_TEST_THREADS:-$(test_core_count "$(test_allowed_cores)")}
[[ $workers =~ ^[1-9][0-9]{0,4}$ ]] || die "parity needs a positive test worker count"
[[ $FG_GATE_ROUTE != legacy ]] || workers=1
unset FASTGATE_PARITY_CAPTURE_SLICE
if [[ $FG_GATE_ROUTE == queued ]]; then
  if (( native )); then slice=$FG_GATE_PAYLOAD_SLICE
  else
    group=$(fg_queue_cgroup) || fg_queue_unavailable "parity could not read its verified scope"
    slice=${group%/*}
  fi
  export FASTGATE_PARITY_CAPTURE_SLICE="/sys/fs/cgroup$slice"
fi
mkdir -p -- tools/parity/target
parity_status=$(mktemp -d "$CTL_ROOT/tools/parity/target/parity-worker.XXXXXXXX")
trap 'rm -f -- "$parity_status/"{incomplete,list-errors,nextest.toml}; rmdir -- "$parity_status"' EXIT
export FASTGATE_PARITY_INCOMPLETE="$parity_status/incomplete"
parity_completion=${FG_NATIVE_PARITY_COMPLETION:-}
unset FG_NATIVE_PARITY_COMPLETION

cd tools/parity
if (( ${#filter[@]} )); then
  # A filter that matches no test would pass after running nothing, so it is resolved first.
  errors="$parity_status/list-errors"
  listed=$(cargo test --locked -q -- --list --format terse 2>"$errors") \
    || { cat "$errors" >&2; die "the parity tests could not be listed: the build failed (above)"; }
  matched=$(sed -n 's/: test$//p' <<<"$listed" | grep -F -- "${filter[0]}" || true)
  [[ -n $matched ]] || die "no parity test matches '${filter[0]}' (see ctl parity -h)"
  say "runs:"; sed 's/^/  /' <<<"$matched"
fi
# --locked: a lock that disagrees with the crates it names fails here instead of being rewritten in
# the checkout; scripts/release/versions.sh refreshes it with every raised version.
status=0
if [[ -n ${FG_LANDING_POSTSUBMIT_DIR:-} ]]; then
  step "tools/parity (postsubmit, $workers test workers)"
  parity_nextest "$workers" || status=$?
elif (( ${#filter[@]} == 0 && workers > 1 )) && command -v cargo-nextest >/dev/null; then
  step "tools/parity (nextest, $workers test workers)"
  parity_nextest "$workers" || status=$?
else
  if (( ${#filter[@]} == 0 && workers > 1 )); then
    warn "cargo-nextest unavailable; running the full parity suite with Cargo"
  fi
  step "tools/parity (cargo test, $workers test workers)"
  FASTGATE_PARITY_CASE_THREADS=1 parity_timed "Cargo tests" \
    cargo test --locked --no-fail-fast "${filter[@]}" -- --nocapture --test-threads "$workers" || status=$?
fi
if [[ -f $FASTGATE_PARITY_INCOMPLETE ]]; then err "Studio oracle selection could not be verified"; exit 3; fi
if [[ -n ${FG_LANDING_POSTSUBMIT_DIR:-} ]] && (( status > 1 )); then exit 3; fi
if (( status != 0 )); then err "parity failed"; exit 1; fi
if (( native )) && [[ -n $parity_completion ]]; then
  if ! printf '%s\n' 'fastgate-parity-complete-v1' > "$parity_completion"; then
    err "parity could not write its completion report"
    exit 3
  fi
fi
ok "parity passed — reports in tools/parity/target/parity/"
