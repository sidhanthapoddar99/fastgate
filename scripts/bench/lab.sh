#!/usr/bin/env bash
# The half of `ctl aws` that runs on the server, from ~/inputs, which holds what `ctl aws push` sent.
# Usage: lab.sh idle | has <repo> <commit> | push <label> | start <run id> | state
set -euo pipefail
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH" XDG_RUNTIME_DIR=/run/user/$(id -u)
LAB=$HOME/fastgate-lab
UNIT=fastgate-bench

# A build or a second plan beside a timed run would change its numbers, so every job needs an idle server.
# pgrep matches exact process names: a pattern over command lines would match this very ssh command.
idle() {
  local jobs
  if systemctl --user is-active --quiet "$UNIT"; then
    echo "refused: the plan $(cat "$LAB/bench/current" 2>/dev/null) is running" >&2; return 1
  fi
  if jobs=$(pgrep -xl 'cargo|cargo-nextest|rustc|fastgate'); then
    printf 'refused: the server is busy:\n%s\n' "$jobs" >&2; return 1
  fi
}

# has <repo> <commit> — whether the project's source is here already, so push need not send it again.
has() { git -C "$LAB/src/$1" cat-file -e "$2^{commit}" 2>/dev/null; }

push() {
  local label=$1 workspace archive repo
  idle
  mkdir -p "$LAB/bench/runs" "$LAB/src"
  cd "$LAB"
  for archive in ~/inputs/source-*.tar.zst; do
    [[ -f $archive ]] || continue
    repo=$(basename "$archive" .tar.zst); repo=${repo#source-}
    # Every tool's checkout is a Git worktree of the source, so it is never replaced under them.
    [[ ! -e src/$repo ]] || { echo "src/$repo is here at another commit; start a new server" >&2; return 1; }
    rm -rf src/.incoming && mkdir src/.incoming
    zstd -dc "$archive" | tar -x -C src/.incoming
    mv "src/.incoming/$repo" "src/$repo"
  done
  rm -rf bench/scripts bench/private bench/build.txt fastgate
  zstd -dc ~/inputs/bench.tar.zst | tar -x -C bench
  zstd -dc ~/inputs/fastgate.tar.zst | tar -x
  source bench/scripts/workspace.sh
  workspace=$(fastgate_workspace fastgate)
  # One target folder for every push, so the second build is short.
  (cd "$workspace" && CARGO_TARGET_DIR=$LAB/build-target cargo build --release --locked)
  install -m755 build-target/release/fastgate ~/.local/bin/fastgate
  # Written last: without it `start` refuses, so a failed build never runs under an older binary.
  { echo "$label"; fastgate --version; sha256sum ~/.local/bin/fastgate; } > bench/build.txt
  cat bench/build.txt
}

start() {               # $1 = the run's id, safe in a path and in Bash; the plan is ~/inputs/plan.json
  local out=$LAB/bench/runs/$1 private=()
  idle
  cd "$LAB"
  [[ -f bench/build.txt ]] || { echo "refused: no finished push on this server" >&2; return 1; }
  [[ ! -d bench/private ]] || private=(--setenv=BENCH_PRIVATE_DIR="$LAB/bench/private")
  mkdir "$out"
  cp ~/inputs/plan.json bench/build.txt "$out/"
  # A user unit, not a child of this ssh session, so the plan outlives the connection.
  systemd-run --user --unit "$UNIT" --collect --setenv=FG_INSTANCE="$(cat ~/inputs/instance)" \
    --setenv=FG_RESULTS="$out/results" --setenv=PATH="$PATH" "${private[@]}" --working-directory="$LAB" \
    bash -lc "python3 bench/scripts/runner.py $out/plan.json > $out/runner.log 2>&1"
  echo "$1" > bench/current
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
