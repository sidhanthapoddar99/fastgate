#!/usr/bin/env bash
# scripts/worktree/_busy.sh — does anything ctl started in a slot still run? SOURCE it after _env.sh.
# create and remove refuse a busy slot, because switching a branch under a running stack, dev loop or
# gate breaks it. trim (by hand or weekly) skips a slot whose processes or gate still run, because
# deleting build outputs under them breaks them. The three callers share slot_busy, and it judges
# each kind of thing by ctl's own records:
#   processes   a process recorded under the slot's LOGS_DIR/run that may still run: the records
#               ctl dev and ctl build start write and ctl stop reads. process_live_records judges
#               them, as it does for ctl dev db stop, and a record it cannot verify counts too.
#   the gate    a gate or run that waits or runs in the slot: memory-scope.sh holds ctl-gate.lock
#               and fastgate holds fastgate-checkout.lock in the slot's git folder, a gate alone and
#               runs shared (_slot_gate_reason).
#   containers  running containers of the slot's compose project: its .env's COMPOSE_PROJECT_NAME,
#               else its folder name as compose reads it. When docker_state says missing or stopped,
#               no container can run. Any other Docker failure counts as busy, because ctl cannot tell.
#               The trim leaves containers out: they run from images and read no build output, and
#               the data core outlives ctl dev on purpose.

# create and remove take the slot's own two locks with slot_hold before they judge it, and keep them
# until its branch has changed, so no run can start in between and read half of each tree. A run that
# starts meanwhile waits for the lock, then reads the new tree.

# The locks in a slot's git folder that a run there holds for as long as it waits or runs.
SLOT_LOCKS=(ctl-gate.lock fastgate-checkout.lock)
SLOT_HELD="" SLOT_HELD_FDS=()   # the slot that slot_hold holds, and its open locks

# slot_hold <slot folder> — hold the slot's locks alone in this shell until slot_release or its exit,
# never waiting. 1, holding nothing, when a run has one or a lock cannot be opened; _slot_gate_reason
# then says which.
slot_hold() {
  local own lock fd
  own=$(git -C "$1" rev-parse --absolute-git-dir 2>/dev/null) || return 1
  for lock in "${SLOT_LOCKS[@]}"; do
    # The file is made as a run makes it: for this user only, and never through a link.
    if [[ -L $own/$lock ]] || ! ( umask 077; : >>"$own/$lock" ) 2>/dev/null \
      || ! { exec {fd}<"$own/$lock"; } 2>/dev/null; then slot_release; return 1; fi
    SLOT_HELD_FDS+=("$fd")
    flock -n -x "$fd" || { slot_release; return 1; }
  done
  SLOT_HELD=$1
}

# slot_release — let go of the locks slot_hold took
slot_release() {
  local fd
  for fd in ${SLOT_HELD_FDS[@]+"${SLOT_HELD_FDS[@]}"}; do exec {fd}<&-; done
  SLOT_HELD="" SLOT_HELD_FDS=()
}

# slot_busy <slot folder> [builds] — print each thing still running there, one per line, and return 0
# when there is any; 1 when the slot is idle. With builds, only processes and the gate count.
slot_busy() {
  local reasons
  reasons=$(_slot_busy_reasons "$1" "${2:-}")
  [[ -n $reasons ]] || return 1
  printf '%s\n' "$reasons"
}

# The slot's .env is read in a subshell, so the caller's environment stays as it was. The slot's own
# keys replace any the caller has, because load_env_file never overwrites a variable that is set.
_slot_busy_reasons() (
  slot=$1 scope=$2
  cd -- "$slot" 2>/dev/null || { echo "its folder $slot cannot be opened"; exit 0; }
  CTL_ROOT=$slot
  unset COMPOSE_PROJECT_NAME "${WT_STORAGE_KEYS[@]}"
  if [[ -f .env ]]; then while IFS= read -r key; do unset "$key" 2>/dev/null || true; done < <(env_keys .env); fi
  load_env_file .env
  if expand_env_refs >/dev/null 2>&1 && resolve_storage_dirs >/dev/null 2>&1; then
    process_live_records || true
  else
    echo "its .env does not resolve LOGS_DIR, so ctl cannot tell whether a process it recorded still runs"
  fi
  _slot_gate_reason "$slot"
  [[ $scope != builds ]] || exit 0
  case $(docker_state) in missing|stopped) exit 0 ;; esac
  project=${COMPOSE_PROJECT_NAME:-$(wt_compose_name "${slot##*/}")}
  if ! ids=$(timeout 10 docker ps -q --filter "label=com.docker.compose.project=$project" 2>/dev/null); then
    echo "Docker did not answer, so ctl cannot tell whether containers of compose project $project run"
  elif [[ -n $ids ]]; then
    echo "$(wc -l <<< "$ids" | tr -d ' ') container(s) of compose project $project run"
  fi
)

# _slot_gate_reason <slot folder> — print a reason when a gate or test run waits or runs in the slot.
# memory-scope.sh holds ctl-gate.lock in the slot's git folder, shared, from its start to its end;
# fastgate holds fastgate-checkout.lock there, alone for a gate and shared for a run. An exclusive flock
# that never waits fails while either is held; a slot that slot_hold holds needs no such test.
_slot_gate_reason() {
  local slot=$1 fd own lock
  if [[ $SLOT_HELD != "$slot" ]] && own=$(git -C "$slot" rev-parse --absolute-git-dir 2>/dev/null); then
    for lock in "${SLOT_LOCKS[@]}"; do
      [[ -e $own/$lock ]] || continue
      if ! { exec {fd}<"$own/$lock"; } 2>/dev/null; then
        echo "its lock $own/$lock cannot be opened, so ctl cannot tell whether a gate or run is there"; return 0
      fi
      if ! flock -n -x "$fd"; then exec {fd}<&-; echo "a gate or run waits or runs there: $own/$lock is held"; return 0; fi
      exec {fd}<&-
    done
  fi
  return 0
}
