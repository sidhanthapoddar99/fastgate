#!/usr/bin/env bash
# The benchmark's commands on the server, from ~/inputs, which holds the archives sent there before a push.
# The server is started with the AWS CLI by the lead for now, and by anyrig later.
# Usage: lab.sh idle | has <repo> <commit> | push <label> [built] | start <run id> |
#        script <label> <file> [args] | stop | state
# FG_LAB, FG_UNIT and FG_INPUTS move the lab folder, the plan's unit and the inputs, for a trial elsewhere.
set -euo pipefail
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH" XDG_RUNTIME_DIR=/run/user/$(id -u)
LAB=${FG_LAB:-$HOME/fastgate-lab}
UNIT=${FG_UNIT:-fastgate-bench}
INPUTS=${FG_INPUTS:-$HOME/inputs}
SWEEP=$LAB/bench/scripts/sweep.py

# A build or a second plan beside a timed run would change its numbers, so every job needs an idle server.
# pgrep matches exact process names: a pattern over command lines would match this very ssh command.
idle() {
  local jobs
  if systemctl --user is-active --quiet "$UNIT"; then
    echo "refused: the plan $(cat "$LAB/bench/current" 2>/dev/null) is running" >&2; return 1
  fi
  if [[ -f $SWEEP ]] && ! jobs=$(python3 -I "$SWEEP" list --lab "$LAB"); then
    printf 'refused: processes of an earlier run are still there; `lab.sh stop` ends them:\n%s\n' "$jobs" >&2; return 1
  fi
  # A build outside the lab, such as one that a person started.
  if jobs=$(pgrep -u "$(id -u)" -xl "${FG_BUSY:-cargo|cargo-nextest|rustc|fastgate|go|dotnet|ctest|cmake|ninja|bazel|node|bun|pytest}"); then
    printf 'refused: the server is busy:\n%s\n' "$jobs" >&2; return 1
  fi
}

# stop — end the plan and everything it started. The runner first puts an edited file back; then the sweep
# ends the sample's scope and the units that fastgate made beside it, which no signal to the plan reaches.
stop() {
  local rc=0
  systemctl --user stop "$UNIT" 2>/dev/null || true     # not loaded: no plan runs, and the sweep still may find its rest
  [[ ! -f $SWEEP ]] || python3 -I "$SWEEP" end --lab "$LAB" || rc=1
  if systemctl --user is-active --quiet "$UNIT"; then echo "the plan's unit $UNIT is still active" >&2; rc=1; fi
  (( rc )) || echo "stopped: nothing of the benchmark runs"
  return "$rc"
}

# has <repo> <commit> — whether the project's source is here already, so push need not send it again.
has() { git -C "$LAB/src/$1" cat-file -e "$2^{commit}" 2>/dev/null; }

push() {                # $1 = the label; `built`: the inputs hold the program, as another server built it
  local built=${2:-} label=$1 workspace archive repo
  idle
  mkdir -p "$LAB/bench/runs" "$LAB/src"
  cd "$LAB"
  for archive in "$INPUTS"/source-*.tar.zst; do
    [[ -f $archive ]] || continue
    repo=$(basename "$archive" .tar.zst); repo=${repo#source-}
    # Every tool's checkout is a Git worktree of the source, so it is never replaced under them.
    [[ ! -e src/$repo ]] || { echo "src/$repo is here at another commit; start a new server" >&2; return 1; }
    rm -rf src/.incoming && mkdir src/.incoming
    zstd -dc "$archive" | tar -x -C src/.incoming
    mv "src/.incoming/$repo" "src/$repo"
  done
  rm -rf bench/scripts bench/private bench/build.txt fastgate
  zstd -dc "$INPUTS/bench.tar.zst" | tar -x -C bench
  zstd -dc "$INPUTS/fastgate.tar.zst" | tar -x
  source bench/scripts/workspace.sh
  workspace=$(fastgate_workspace fastgate)
  if [[ $built == built ]]; then
    [[ $(head -n 1 "$INPUTS/build.txt") == "$label" ]] || { echo "the program sent is not $label" >&2; return 1; }
    install -m755 "$INPUTS/fastgate" ~/.local/bin/fastgate
    # The checksum proves that these are the other server's bytes, and the version that they start here.
    [[ $(sha256sum < ~/.local/bin/fastgate | cut -d ' ' -f 1) == "$(sed -n 3p "$INPUTS/build.txt" | cut -d ' ' -f 1)" ]] \
      || { echo "the program did not arrive whole" >&2; return 1; }
  else
    # One target folder for every push, so the second build is short.
    (cd "$workspace" && CARGO_TARGET_DIR=$LAB/build-target cargo build --release --locked)
    install -m755 build-target/release/fastgate ~/.local/bin/fastgate
  fi
  # Written last: without it `start` refuses, so a failed build never runs under an older binary.
  { echo "$label"; fastgate --version; sha256sum ~/.local/bin/fastgate; } > bench/build.txt
  cat bench/build.txt
}

start() {               # $1 = the run's id, safe in a path and in Bash; the plan is plan.json in the inputs
  local out=$LAB/bench/runs/$1 private=()
  idle
  cd "$LAB"
  [[ -f bench/build.txt ]] || { echo "refused: no finished push on this server" >&2; return 1; }
  [[ ! -d bench/private ]] || private=(--setenv=BENCH_PRIVATE_DIR="$LAB/bench/private")
  # A wrong tool or config name would show only when its cell is reached, hours later.
  env "${private[@]#--setenv=}" FG_LAB="$LAB" python3 bench/scripts/runner.py "$INPUTS/plan.json" --check || return 1
  mkdir "$out"
  cp "$INPUTS/plan.json" bench/build.txt "$out/"
  # A user unit, not a child of this ssh session, so the plan outlives the connection. However it ends, a
  # bare `systemctl stop` included, ExecStopPost ends what the samples left outside the unit.
  systemd-run --user --unit "$UNIT" --collect --setenv=FG_INSTANCE="$(cat "$INPUTS/instance")" --setenv=FG_LAB="$LAB" \
    --setenv=FG_REFERENCE="${FG_REFERENCE:-1}" \
    -p TimeoutStopSec=180 -p "ExecStopPost=/usr/bin/python3 -I $SWEEP end --lab $LAB" \
    --setenv=FG_RESULTS="$out/results" --setenv=PATH="$PATH" "${private[@]}" --working-directory="$LAB" \
    bash -lc "python3 bench/scripts/runner.py $out/plan.json > $out/runner.log 2>&1"
  echo "$1" > bench/current
}

# script <label> <file> [args…] — run one Python script of the private projects as the plan's unit. Its first
# argument is its work folder. The run's folder keeps its name, so a script that can go on from its own
# results does so when it is started again.
script() {
  local out=$LAB/bench/runs/script-$1 file=$LAB/bench/private/$2
  shift 2
  idle
  [[ -f $LAB/bench/build.txt ]] || { echo "refused: no finished push on this server" >&2; return 1; }
  [[ -f $file ]] || { echo "refused: the push brought no ${file##*/}" >&2; return 1; }
  mkdir -p "$out/results" "$out/work"
  cp "$LAB/bench/build.txt" "$out/"
  echo '{"event": "start"}' >> "$out/results/progress.jsonl"
  { printf '%q ' python3 "$file" "$out/work" "$@"; echo; } > "$out/command"
  systemd-run --user --unit "$UNIT" --collect --setenv=PATH="$PATH" -p MemoryAccounting=yes -p TimeoutStopSec=180 \
    -p "ExecStopPost=/usr/bin/python3 -I $SWEEP end --lab $LAB" --working-directory="$out" \
    bash -lc "bash $out/command >> $out/script.log 2>&1 && echo '{\"event\": \"done\"}' >> $out/results/progress.jsonl"
  echo "${out##*/}" > "$LAB/bench/current"
}

state() {               # one line: running | done | stopped | none, the last run, and its last event
  local last event word=stopped
  last=$(cat "$LAB/bench/current" 2>/dev/null) || { echo none; return; }
  event=$(tail -n 1 "$LAB/bench/runs/$last/results/progress.jsonl" 2>/dev/null || true)
  if systemctl --user is-active --quiet "$UNIT"; then word=running
  elif [[ $event == *'"event": "done"'* ]]; then word=done; fi
  printf '%s %s %s\n' "$word" "$last" "$event"
}

"$@"
