#!/usr/bin/env bash
# release/checks.sh — one part of the release's checks, on the commit RELEASE_SHA names. The release
# workflow splits them over several machines that start beside the builds.
#
#   bash scripts/release/checks.sh <fmt|clippy|typecheck|check|live>…      the named checks, in order
#   bash scripts/release/checks.sh test (--only <f> | --skip <f>)…         one shard of the tests
#
# Each check calls its tool directly, never fastgate, so the program is not the judge of its own
# release: rustfmt, Clippy, cargo check for the host and for each target of rust-toolchain.toml,
# ctl check, and cargo test, with live-tests.sh for the tests that start a real pytest, Vitest and the
# like. A checkout on CI has no earlier run to trust, so every check runs in full.
# The tools get only their runtime settings, so no token a step may hold reaches the code under test,
# and a fastgate home of their own in a new folder, because a test build refuses the account's own.
# A check that could not run exits 3, which fails the job.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/worktree/_git.sh"

usage="usage: checks.sh <fmt|clippy|typecheck|check|live>… | checks.sh test (--only <filter> | --skip <filter>)…"
(( $# )) || die "$usage"
[[ -n ${RELEASE_SHA:-} ]] || die "RELEASE_SHA is not set; the workflow gives it the commit the plan picked"
[[ $RELEASE_SHA =~ ^[0-9a-f]{40}$ ]] || die "RELEASE_SHA is not a full commit: $RELEASE_SHA"
APP=fastgate

require_checkout() {
  local dirty
  [[ $(wt_commit "$CTL_ROOT" HEAD) == "$RELEASE_SHA" ]] || die "check out RELEASE_SHA before the checks"
  dirty=$(wt_dirty "$CTL_ROOT") || die "cannot verify the checks' checkout"
  [[ -z $dirty ]] || die "the checks' checkout has uncommitted changes: $dirty"
}

scratch=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/fastgate-checks.XXXXXX") || die "could not make the checks' home folder"
trap 'rm -rf -- "$scratch"' EXIT

# bare <command…> — the command with nothing from the job's environment but what a run needs
bare() {
  env -i "PATH=$PATH" "HOME=$HOME" "CI=${CI:-}" "XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-}" \
    "DBUS_SESSION_BUS_ADDRESS=${DBUS_SESSION_BUS_ADDRESS:-}" "FASTGATE_HOME=$scratch/home" "$@"
}

# cross_targets — the `targets` of the app's rust-toolchain.toml, one per line: none when the key is
# absent, and a stop when it is not a one-line list of quoted names, because a misread list would
# skip a cross check and still pass.
cross_targets() {
  local file=$APP/rust-toolchain.toml line item list=()
  local list_re='^[[:space:]]*targets[[:space:]]*=[[:space:]]*\[([^]#]*)\][[:space:]]*(#.*)?$'
  local name_re='^[[:space:]]*"([a-z0-9_]+(-[a-z0-9_]+)+)"[[:space:]]*$'
  line=$(grep -E '^[[:space:]]*targets[[:space:]]*=' "$file") \
    || { (( $? == 1 )) && return 0; die "$file: could not be read"; }
  [[ $line != *$'\n'* && $line =~ $list_re ]] \
    || die "$file: cannot read \`targets\` — write it as one line, targets = [\"<target>\", …]"
  IFS=, read -ra list <<< "${BASH_REMATCH[1]}"
  for item in ${list[@]+"${list[@]}"}; do
    [[ $item =~ $name_re ]] || die "$file: \`targets\` holds '$item', which is not a quoted target name"
    printf '%s\n' "${BASH_REMATCH[1]}"
  done
}

# typecheck — cargo check for the host, then for each cross target with warnings denied, so code
# only Linux uses stays behind its cfg. Without default features, because bundled C libraries need
# a C cross compiler.
typecheck() {
  local targets t
  targets=$(cross_targets)
  ( cd "$APP" && bare cargo check --workspace --all-targets --locked )
  for t in $targets; do
    step "typecheck (cargo check --target $t)"
    [[ -d $(cd "$APP" && rustc --print target-libdir --target "$t") ]] \
      || { err "the Rust target $t is not installed — run: rustup target add $t (from $APP)"; exit 3; }
    ( cd "$APP" && bare RUSTFLAGS="-D warnings" \
        cargo check --workspace --all-targets --no-default-features --locked --target "$t" )
  done
}

# The tests start in a scope of the user's systemd with swap off, as scripts/common/memory-scope.sh
# starts them on a workstation. A GitHub runner starts the job in a system service and has swap.
# There a test cannot move a process between its own cgroups, a run's slice takes another name, and
# fastgate rightly refuses FASTGATE_GUARD=off. No memory lid: the runner holds nothing else.
user_scope=(systemd-run --user --scope --quiet --expand-environment=no -p MemorySwapMax=0 --)

# scoped <command…> — the command in such a scope, from the app's folder. Its output goes to the
# screen and stays in $output. The command leaves a mark once it runs inside the scope, so a scope
# that never started is told from a test run that failed: exit codes cannot tell systemd-run's
# failure from the command's. The random tests of the run graph play a third of their seeds unless
# FG_GRAPH_SEEDS asks for all. The tests find no CI, because fastgate and Cargo both work another way
# where it is set, so they run here as they do on a workstation. A test of CI sets it itself.
output="$scratch/tests.log"
scoped() {
  local started="$scratch/tests.started" result=0
  rm -f -- "$started"
  ( umask 077 && cd "$APP" && bare NO_COLOR=1 FG_GRAPH_SEEDS=all "${user_scope[@]}" \
      bash -c 'unset CI; : > "$0" && exec "$@"' "$started" "$@" ) >"$output" 2>&1 || result=$?
  cat -- "$output"
  [[ -e $started ]] \
    || { err "the tests need a user systemd scope, and systemd-run --user could not start one"; exit 3; }
  return "$result"
}

# tests <filters…> — cargo test narrowed to --only and --skip. libtest runs a test whose name holds
# one of the --only filters, or any test when there is none, and leaves out every test whose name
# holds a --skip filter, in each test program and doctest. cargo test exits 0 when the filters match
# nothing, so the run counts only when libtest reports a passing test.
tests() {
  local only=() args=() result=0
  (( $# )) || die "$usage"
  while (( $# )); do
    case $1 in
      --only|--skip) [[ ${2:-} && $2 != -* ]] || die "$1 needs a test name filter that does not start with -"
                     if [[ $1 == --only ]]; then only+=("$2"); else args+=(--skip "$2"); fi; shift 2 ;;
      *) die "$1 is not --only or --skip; $usage" ;;
    esac
  done
  # Cargo keeps no incremental files where CI is set, and a runner never builds twice.
  scoped cargo --config build.incremental=false test --workspace --locked --no-fail-fast -- \
    ${only[@]+"${only[@]}"} ${args[@]+"${args[@]}"} \
    || result=$?
  grep -Eq '^test result: ok\. [1-9][0-9]* passed;' "$output" \
    || { err "the filters matched no passing test, or cargo reported none"; return 1; }
  return "$result"
}

require_checkout
if [[ $1 == test ]]; then
  section "test ${*:2} (release, in full)"
  tests "${@:2}"
else
  for check; do
    case $check in fmt|clippy|typecheck|check|live) ;; *) die "$check is not a check; $usage" ;; esac
  done
  for check; do
    section "$check (release, in full)"
    case $check in
      fmt)       ( cd "$APP" && bare cargo fmt --check ) ;;
      clippy)    ( cd "$APP" && bare cargo clippy --workspace --all-targets --locked -- -D warnings ) ;;
      typecheck) typecheck ;;
      check)     bare ./ctl check ;;
      live)      scoped bash "$CTL_ROOT/scripts/release/live-tests.sh" ;;
    esac
  done
fi
# A check that wrote into its tree is caught here.
require_checkout
