#!/usr/bin/env bash
# Run a command, such as a raw cargo test, from the current folder under the memory lid of
# scripts/gate/_lock.sh, sized by the TESTING settings. Any number of them run side by side.
set -euo pipefail
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
source "$script_dir/_lib.sh"
source "$script_dir/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_lock.sh"

if is_help "${1:-}"; then
  printf '%s\n' "Usage: scripts/common/memory-scope.sh -- <command> [args…]"
  exit 0
fi
(( $# >= 2 )) && [[ $1 == -- ]] || die "use scripts/common/memory-scope.sh -- <command> [args…]"
shift

invoke_from=$PWD
cd "$CTL_ROOT"
test_settings_init
cd "$invoke_from"
gate_checkout_hold
gate_lid_reexec "$script_dir/memory-scope.sh" -- "$@"
if [[ $GATE_LID == bare ]]; then
  err "could not run under the gate memory lid (systemd-run --user)"
  exit 3
fi
exec "$@"
