#!/usr/bin/env bash
# test/parity.sh — `ctl parity [filter]`. The Studio parity harness in tools/parity/: fast-gate's
# selection against Studio's own scripts/common/targets.sh, under the TESTING settings of .env. The
# gate's parity row runs it as its test rung. FASTGATE_PARITY_STUDIO in .env names the checkout; with
# none it exits 3, "skipped: no Studio checkout", because a parity check that could not run never
# passes, and CI has no Studio.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"

usage() { print_help "parity" "Compare fast-gate's selection and lint findings with Studio's own." \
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
            fast-gate, which must agree on the verdict, and fast-gate must report findings
            written out by hand from the tool's output
  each_check_rung_selects_the_units_studio_checks
            Studio's CHECK_UNITS as fast-gate check units: for one changed file per owner, pairs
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

Each check fails on a target Studio selects that fast-gate does not, and on an extra target with
no accepted explanation in tools/parity/src/explained.rs. Reports: tools/parity/target/parity/.

Settings
  FASTGATE_PARITY_STUDIO   in .env: the Studio checkout with a fast-gate.toml, as an absolute path.
                           Only read-only git commands run there; the lint checks run Studio's
                           tools in a scratch copy that links its node_modules and .venv folders.
                           A value in the shell wins.

Exit codes
  0   every check passed
  1   a check failed, or the harness did not build
  3   no Studio checkout or incomplete selection receipt"; }

FG_GATE_ARGS=("$@")
is_help "${1:-}" && { usage; exit 0; }
filter=()
while (( $# )); do case "$1" in
  -*) die "unknown flag $1 (see ctl parity -h)" ;;
  *)  (( ${#filter[@]} == 0 )) || die "give one filter at most"; filter=("$1") ;;
esac; shift; done
fg_gate_worker parity "${BASH_SOURCE[0]}" "${FG_GATE_ARGS[@]}"
if [[ -z ${FASTGATE_PARITY_STUDIO:-} ]]; then
  warn "skipped: no Studio checkout — set FASTGATE_PARITY_STUDIO in .env (see .env.template); nothing was compared"
  exit 3
fi
[[ -f $FASTGATE_PARITY_STUDIO/fast-gate.toml && -f $FASTGATE_PARITY_STUDIO/scripts/common/targets.sh ]] \
  || die "FASTGATE_PARITY_STUDIO is $FASTGATE_PARITY_STUDIO, which is no Studio checkout with a fast-gate.toml"
export FASTGATE_PARITY_STUDIO
require_tools cargo bash git perl
if (( ${#filter[@]} )); then
  # A filter that matches no test would pass after running nothing, so it is resolved first.
  errors=$(mktemp)
  listed=$(cd tools/parity && cargo test --locked -q -- --list --format terse 2>"$errors") \
    || { cat "$errors" >&2; rm -f "$errors"; die "the parity tests could not be listed: the build failed (above)"; }
  rm -f "$errors"
  matched=$(sed -n 's/: test$//p' <<<"$listed" | grep -F -- "${filter[0]}" || true)
  [[ -n $matched ]] || die "no parity test matches '${filter[0]}' (see ctl parity -h)"
  say "runs:"; sed 's/^/  /' <<<"$matched"
fi
parity_status=$(mktemp -d)
trap 'rm -f -- "$parity_status/incomplete"; rmdir -- "$parity_status"' EXIT
export FASTGATE_PARITY_INCOMPLETE="$parity_status/incomplete"
step "tools/parity (cargo test)"
# --locked: a lock that disagrees with the crates it names fails here instead of being rewritten in
# the checkout; scripts/release/versions.sh refreshes it with every raised version.
( cd tools/parity && cargo test --locked ${filter[@]+"${filter[@]}"} -- --nocapture ) || {
  if [[ -f $FASTGATE_PARITY_INCOMPLETE ]]; then err "Studio oracle selection could not be verified"; exit 3; fi
  err "parity failed"; exit 1
}
ok "parity passed — reports in tools/parity/target/parity/"
