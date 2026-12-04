#!/usr/bin/env bash
# Source from merge.sh after _git.sh.

# Verify the active pin under the mode interlock. The landing worker admits its own gates.
landing_queue_binary() (
  local helper probe=0
  source "$CTL_ROOT/scripts/common/_test-settings.sh" || return 3
  for helper in _queue _queue-pin _queue-mode _queue-lock _queue-legacy _queue-native; do
    source "$CTL_ROOT/scripts/gate/$helper.sh" || return 3
  done
  fg_queue_open_state
  fg_queue_refuse_outer_lock
  fg_queue_admission_take
  if ! fg_queue_has_active; then
    fg_queue_require_accepting
    return 125
  fi
  if ! fg_gate_native_pin; then
    fg_queue_require_accepting
    fg_queue_unavailable "the active pin is unavailable"
  fi
  timeout 5s "$FG_QUEUE_BINARY" land --help >/dev/null 2>&1 || probe=$?
  fg_queue_require_accepting
  case $probe in
    0) printf '%s\n' "$FG_QUEUE_BINARY" ;;
    2) return 125 ;;
    *) fg_queue_unavailable "cannot verify landing support on the active pin (exit $probe)" ;;
  esac
)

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
