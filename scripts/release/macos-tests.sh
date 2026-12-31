#!/usr/bin/env bash
# release/macos-tests.sh — the tests that only a Mac can run, for the release workflow's macOS job.
#
#   bash scripts/release/macos-tests.sh
#
# The test shards run on Linux, which never builds the macOS backend or the CLI's macOS tests, and
# where resources work another way. This runs those tests, and the unit tests of
# resources and of the run graph, whose files, locks and file times are the system's own. It names
# groups instead of whole crates, because publish waits for it: a group joins once it has passed on a
# Mac. Every filter must run at least one test, because Cargo passes when a filter matches none, and
# a renamed module would then leave its tests unrun. It runs every group, then exits 1 if one failed.
# macOS ships bash 3.2, so nothing here needs a newer one.
set -uo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../fastgate" || exit 1
umask 077
log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT
failed=0

# group <package> <--lib, --bin <name> or --test <name>> [<filter>…] — no filter runs them all.
group() {
  local what=() filter
  what=(-p "$1" "$2"); shift 2
  case ${what[2]} in --bin|--test) what+=("$1"); shift ;; esac
  echo "::group::${what[*]} -- $*"
  NO_COLOR=1 cargo test --locked --no-fail-fast "${what[@]}" -- "$@" 2>&1 | tee "$log" || failed=1
  echo "::endgroup::"
  for filter in "${@:-}"; do
    awk -v name="$filter" '/^test .+ \.\.\. ok$/ && (name == "" || index($0, name)) { found = 1 }
      END { exit !found }' "$log" \
      || { echo "✗ no test passed for '${filter:-any name}' in ${what[*]}" >&2; failed=1; }
  done
}

group fastgate-base --lib fs::one_volume
group fastgate-exec --lib isolation::darwin::macos_tests isolation::darwin::trail process::native_case::unix process::capture scratch::tests
group fastgate-queue --lib lease::external machine::procs machine::other::tests clock::tests admit::pending::window
group fastgate-graph --lib
group fastgate-cache --lib graph::
group fastgate-run --lib session::resources verdict_cache::decide_tests::resources
group fastgate-workspace --lib form::lower::resource
group fastgate-lang-rust --lib builds::old
group fastgate --bin fastgate commands::resources commands::cache::daily::checkout
group fastgate --test integration
(( failed == 0 )) || { echo "✗ a macOS test failed, or a group ran none" >&2; exit 1; }
echo "✓ the macOS tests pass on $(uname -sm)"
