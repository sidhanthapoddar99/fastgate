#!/usr/bin/env bash
# release/live-tests.sh — the tests that start a real tool: pytest, Vitest, Jest, Bun, TypeScript and
# the .NET SDK. They are marked #[ignore], because a plain `cargo test` brings none of these.
#
#   bash scripts/release/live-tests.sh [<filter>…]     all of them, or those whose name holds a filter
#
# fastgate/live-tools/ pins the tools, and this script installs them: the programs with mise, the
# packages with npm and pip into `~/.cache/live-tools`. They stay outside the checkout, because fastgate
# passes over an active Python environment that belongs to another checkout than the sample's. The tests
# also need Docker, and the network for NuGet.
# Each of the two test programs runs every ignored test that it has, but for the few that are named
# here because another test starts them or a person does. So a new one cannot be left out unseen.
# A tool that could not be installed exits 3, because the tests then could not run.
set -uo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P) || exit 3
pins=$root/fastgate/live-tools made=$HOME/.cache/live-tools
umask 077
log=$(mktemp) || exit 3
trap 'rm -f "$log"' EXIT
failed=0 ran=0

# programs — the ones that mise.toml names, first on PATH for all that follows. Whoever starts this
# script trusts its checkout, so mise need not ask.
programs() {
  local found
  cd -- "$pins" || return
  MISE_TRUSTED_CONFIG_PATHS=$root mise install || return
  found=$(MISE_TRUSTED_CONFIG_PATHS=$root mise env -s bash) || return
  eval "$found"
}

# packages <tool> <lock file> <command> — what the lock file names, in the folder that `at` names.
# The command gets the lock file. It runs once for each content of that file and of mise.toml,
# because an environment of Python holds only for the Python that made it. The folder's name holds
# their checksum, so two checkouts with other pins do not replace each other's packages.
at() { local sum; sum=$(cat -- "$pins/$1/$2" "$pins/mise.toml" | cksum) && printf '%s' "$made/$1-${sum%% *}"; }
packages() {
  local to lock=$pins/$1/$2
  to=$(at "$1" "$2") || return
  cat -- "$lock" "$pins/mise.toml" | cmp -s - "$to/installed" && return
  rm -rf -- "$to" && mkdir -p -- "$to" && cd -- "$to" || return
  "$3" "$lock" && cat -- "$lock" "$pins/mise.toml" > installed
}
of_node() { cp -- "${1%/*}/package.json" "$1" . && npm ci --ignore-scripts --no-audit --no-fund; }
of_python() {
  python3 -m venv --without-pip . \
    && python3 -m pip --python "$PWD/bin/python" install --quiet --require-hashes --requirement "$1"
}

# suite <words of cargo…> — one test program. Cargo passes when a filter matches none of its tests, so
# the programs that passed at least one are counted.
suite() {
  NO_COLOR=1 cargo test --locked --no-fail-fast "$@" 2>&1 | tee "$log" || failed=1
  ! grep -Eq '^test result: [a-zA-Z]+\. [1-9][0-9]* passed;' "$log" || ran=$((ran + 1))
}

programs && packages pytest requirements.txt of_python && packages vitest package-lock.json of_node \
  && packages jest package-lock.json of_node && packages typescript package-lock.json of_node \
  || { echo "✗ a pinned tool of fastgate/live-tools/ could not be installed" >&2; exit 3; }
pytest=$(at pytest requirements.txt)/bin/python vitest=$(at vitest package-lock.json)/node_modules
export FG_PYTEST_PYTHON=$pytest FG_EVENTS_PYTHON=$pytest
export FG_WEB_VITEST=$vitest FG_EVENTS_VITEST=$vitest FG_RETRY_VITEST_MODULES=$vitest
FG_WEB_JEST=$(at jest package-lock.json)/node_modules
export FG_WEB_JEST FG_EVENTS_JEST=$FG_WEB_JEST
FG_WEB_TSC=$(at typescript package-lock.json)/node_modules
export FG_WEB_TSC

cd -- "$root/fastgate" || exit 3
suite -p fastgate-run --lib -- --ignored --skip child_between_stage_and_publication "$@"
suite -p fastgate --test integration -- --ignored --skip runners::fixtures::sample_child \
  --skip execution::dispatch::independent_checkouts_pack_jobs_without_a_gate_wide_lease "$@"
least=2; (( $# == 0 )) || least=1
(( ran >= least )) || { echo "✗ a test program passed none of these tests${*:+: $*}" >&2; failed=1; }
(( failed == 0 )) || { echo "✗ a test with a real tool failed or did not run" >&2; exit 1; }
echo "✓ the tests with real tools pass"
