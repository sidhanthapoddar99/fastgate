#!/usr/bin/env bash
# Source from merge.sh after _git.sh.

landing_require_checkout() {
  local checkout=$1 expected_branch=$2 expected_head=$3 dirty
  [[ $(wt_current_branch "$checkout") == "$expected_branch" && $(wt_commit "$checkout" HEAD) == "$expected_head" ]] ||
    die "$checkout did not stay at $expected_branch ($expected_head); run ctl merge again"
  dirty=$(wt_dirty "$checkout") || die "cannot verify the worktree at $checkout"
  [[ -z $dirty ]] || die "$checkout has uncommitted changes; commit or move them before landing"
}

# Serialize this repository's landings and their counter, without changing queue admission.
landing_lock_take() {
  local common
  common=$(wt_git "$main_tree" rev-parse --path-format=absolute --git-common-dir) ||
    die "cannot locate landing bookkeeping"
  landing_counter="$common/ctl-landing-reuse"
  exec {landing_fd}>>"$common/ctl-landing.lock" || die "cannot open the landing lock"
  flock -n -x "$landing_fd" || die "another landing holds the repository lock"
}

# Count only successful landings following the last full gate. Any missing record, including a
# main tip advanced outside this script, requires reestablishing the count with a full gate.
landing_count() {
  local baseline=$1 record
  [[ -f $landing_counter && ! -L $landing_counter ]] || return 1
  record=$(cat -- "$landing_counter") || return 1
  [[ $record =~ ^"$baseline"\ ([0-9]|1[0-9]|2[0-4])$ ]] || return 1
  printf '%s\n' "${BASH_REMATCH[1]}"
}

landing_remember() (
  local head=$1 count=$2 temp
  temp=$(mktemp -- "${landing_counter}.XXXXXX") || return 1
  trap 'rm -f -- "$temp"' EXIT
  printf '%s %s\n' "$head" "$count" >"$temp" && mv -T -- "$temp" "$landing_counter"
)

landing_gate() {
  local head=$1 reuse=$2 rc=0; shift 2
  landing_require_checkout "$slot" "$branch" "$head"
  (
    exec {landing_fd}>&-
    cd "$slot" && CTL_MERGE=1 GATE_REUSE="$reuse" ./ctl gate "$@"
  ) || rc=$?
  (( rc != 3 )) || die "the gate could not run all of its checks (named above), so nothing lands"
  (( rc == 0 )) || die "the gate is red; fix it on $branch, then run ctl merge $branch again"
  landing_require_checkout "$slot" "$branch" "$head"
}

landing_locked_metadata() {
  local workspace
  for workspace in apps/fastgate tools/parity; do
    (cd "$slot/$workspace" && cargo metadata --locked --offline --format-version 1 >/dev/null) ||
      die "locked offline Cargo metadata failed for $workspace; nothing lands"
  done
}
