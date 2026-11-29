#!/usr/bin/env bash
# test/parity.sh — `ctl parity [filter]`. The Studio parity harness in tools/parity/: fast-gate's
# selection against Studio's own scripts/common/targets.sh, under the TESTING settings of .env. It
# is not a test rung, because it reads a Studio checkout that CI does not have; a missing checkout
# fails, because a parity check that could not run never passes.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/common/_test-settings.sh"

usage() { print_help "parity" "Compare fast-gate's selection with Studio's own, four ways." \
  "parity [filter] [-h]" \
"Checks  (tools/parity/tests/parity.rs)
  check_1   every tracked file of the Studio checkout alone
  check_2   a made-up nested path for each targets.sh case arm with a star
  check_3   200 first-parent commits of Studio main, each against its parent
  check_4   git fixtures: a rename, a deletion, ignored untracked files, a clean tree,
            documentation only, and a project below the git root

A filter runs the tests whose names contain it, as cargo test does, and lists them first; a
filter that matches no test fails, because a run of nothing proves nothing.

Each check fails on a target Studio selects that fast-gate does not, and on an extra target with
no accepted explanation in tools/parity/src/explained.rs. Reports: tools/parity/target/parity/.

Settings
  FASTGATE_PARITY_STUDIO   the Studio checkout with a fast-gate.toml (default: the testbed, Studio
                           worktree slot 2). Only read-only git commands run there."; }

is_help "${1:-}" && { usage; exit 0; }
filter=()
while (( $# )); do case "$1" in
  -*) die "unknown flag $1 (see ctl parity -h)" ;;
  *)  (( ${#filter[@]} == 0 )) || die "give one filter at most"; filter=("$1") ;;
esac; shift; done
test_settings_init
require_tools cargo bash git
if (( ${#filter[@]} )); then
  # A filter that matches no test would pass after running nothing, so it is resolved first.
  listed=$(cd tools/parity && cargo test --locked -q -- --list --format terse 2>/dev/null) \
    || die "the parity tests could not be listed; run ctl parity with no filter to see the build error"
  matched=$(sed -n 's/: test$//p' <<<"$listed" | grep -F -- "${filter[0]}" || true)
  [[ -n $matched ]] || die "no parity test matches '${filter[0]}' (see ctl parity -h)"
  say "runs:"; sed 's/^/  /' <<<"$matched"
fi
step "tools/parity (cargo test)"
# --locked: a lock that disagrees with the crates it names fails here instead of being rewritten in
# the checkout; scripts/release/versions.sh refreshes it with every raised version.
( cd tools/parity && cargo test --locked ${filter[@]+"${filter[@]}"} -- --nocapture ) || { err "parity failed"; exit 1; }
ok "parity passed — reports in tools/parity/target/parity/"
