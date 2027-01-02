#!/usr/bin/env bash
# scripts/gate/_lock.sh — a heavy raw run marks its checkout as busy and stays under a memory lid.
# SOURCE this after _lib.sh and scripts/common/_test-settings.sh, which sizes the lid.
# scripts/common/memory-scope.sh is its one caller. Runs wait for no other run: fastgate shares the
# machine through its own queue, and raw commands share it as Linux divides it.
#
#   THE MARK   a shared flock on ctl-gate.lock in the checkout's git folder, from before the run to its
#              end. scripts/worktree/_busy.sh tests it with an exclusive flock that never waits, and
#              keeps it while it switches the slot's branch. So ctl worktree never changes the files
#              under a run. Any number of runs hold it together. The kernel drops it when the last
#              process holding it ends, so there is never a stale mark. Keep the file name stable.
#   THE LID    the whole run — every worker, compiler and browser — inside one memory-capped scope:
#              the memory budget of the TESTING settings (TEST_MEMORY, else 80 % of what is available
#              at the start). Reach the lid and the RUN is killed, never the machine. Swap is off
#              inside the lid. It needs `systemd-run --user` (cgroup v2); without it the run goes bare
#              and says so once.
#
# Exit codes: 137 = killed at the lid.

_gl_say() { printf '%s\n' "$*" >&2; }

# gate_checkout_hold — mark the checkout as busy for the rest of this process and its children. It waits
# only while ctl worktree switches the slot's branch. The mark lives in the git folder, where git status
# never sees it. Outside a git checkout no worktree needs it.
gate_checkout_hold() {
  local own
  [[ -z ${GATE_LID:-} ]] || return 0     # the inner half of a lidded run holds it through its parent
  own=$(git -C "$CTL_ROOT" rev-parse --absolute-git-dir 2>/dev/null) || return 0
  command -v flock >/dev/null 2>&1 || die "marking the checkout as busy needs flock (util-linux)"
  exec {GATE_CHECKOUT_FD}>>"$own/ctl-gate.lock" || die "cannot open the checkout's gate lock $own/ctl-gate.lock"
  flock -s "$GATE_CHECKOUT_FD" || die "could not take the checkout's gate lock $own/ctl-gate.lock"
}

# gate_lid_reexec <script> [args…] — run the script again inside the lid and NEVER RETURN; the
# inner run (GATE_LID set) returns at once and does the work. Call it after gate_checkout_hold.
gate_lid_reexec() {
  [[ -z ${GATE_LID:-} ]] || return 0
  local lid_mib how rc=0
  lid_mib=$(test_memory_budget_mib) || exit 1
  how="$(test_memory_budget_words)"
  [[ -n ${TEST_MEMORY:-} ]] || how+=" · TEST_MEMORY overrides"
  if ! command -v systemd-run >/dev/null 2>&1 || ! systemd-run --user --scope --quiet --expand-environment=no -p MemoryMax=1G -- true >/dev/null 2>&1; then
    _gl_say "! no memory lid: systemd-run --user is not available here — the run goes bare"
    export GATE_LID=bare; return 0
  fi
  _gl_say "· memory lid $(test_human "$lid_mib") ($how)"
  # The argument vector can contain dollar signs in a test filter or command.
  # Keep the mark in the coordinator while checks run. Do not pass its descriptor to tools.
  GATE_LID="$lid_mib" systemd-run --user --scope --quiet --expand-environment=no -p "MemoryMax=${lid_mib}M" -p MemorySwapMax=0 -p OOMPolicy=kill -- bash -c '
    descriptor=$1
    if [[ -n $descriptor ]]; then exec {descriptor}>&-; fi
    shift
    exec bash "$@"
  ' bash "${GATE_CHECKOUT_FD:-}" "$@" &
  { wait $!; } 2>/dev/null || rc=$?
  if (( rc == 137 )); then
    _gl_say ""; _gl_say "✗ OUT OF MEMORY — the run was killed at the $(test_human "$lid_mib") lid."
    _gl_say "  Run it again with a bigger lid (TEST_MEMORY in .env), or fewer compiler jobs (TEST_BUILD_JOBS)."
  fi
  exit "$rc"
}
