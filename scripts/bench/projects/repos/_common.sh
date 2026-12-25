# Helpers every adapter sources. CONFIGS is exported by the runner (or the prep scripts).

# An adapter's breaks (broken.py says what each holds). Declared here, so that an adapter without one
# gives an empty answer and not a Bash error.
declare -gA BREAK_FILE=() BREAK_LINE=() BREAK_FIND=() BREAK_WHOLE=() BREAK_CASE=()
declare -ga BREAKS=() MORE_TOOLS=()

# config_files <folder of configs/, or checkout> — every config file there, one a line, as its path below that folder:
# .fastignore and what .fastgate/ holds, except its local/, which belongs to one checkout.
config_files() {
  local root=$1 file
  local -a found=("$root/.fastignore")
  [[ ! -d $root/.fastgate ]] || mapfile -t -O 1 found < <(
    find -L "$root/.fastgate" -path "$root/.fastgate/local" -prune -o -type f -print | LC_ALL=C sort)
  for file in "${found[@]}"; do
    [[ ! -f $file ]] || printf '%s\n' "${file#"$root"/}"
  done
}

# retired_files <note> <the new config's paths…> — the files that an earlier install put in this checkout and that
# the new config does not hold, one a line. A file of the project's own is never among them.
retired_files() {
  local note=$1 old; shift
  local -A stays=()
  [[ -f $note.files ]] || return 0
  for old in "$@"; do stays[$old]=1; done
  while IFS= read -r old; do
    case $old in
      *..*) ;;
      .fastignore|.fastgate/*) [[ -n ${stays[$old]:-} ]] || printf '%s\n' "$old" ;;
    esac
  done < "$note.files"
}

# Put the repo's fastgate config at the checkout root, where fastgate reads every path from, and
# commit it in this checkout (a local commit on the instance only). An untracked or ignored config
# is missing from HEAD, so `fastgate run --changed HEAD` sees "no earlier input state" for it and
# selects every target, which would turn every edit into a full run. Worktrees made from this
# checkout's HEAD carry the commit, so calling this again there commits nothing.
# Extra files a config's commands need in the checkout, such as a script that merges reports, go in with it:
# an untracked file would count as a change. $3... = files under $CONFIGS/files/ to copy to the root.
# It notes the config's name and the extra files in the checkout's Git folder, so the runner can prove
# before every run that the checkout still holds what configs/ holds now, and install it again if not.
install_config() {      # $1 = checkout, $2 = the config's name, $3... = extra files
  local checkout=$1 repo=$2 file; shift 2
  local source="$CONFIGS/$repo" note
  local -a own=() removed=()
  [[ -f $source/.fastgate/fastgate.yaml ]] || { echo "missing config: $repo has no .fastgate/fastgate.yaml" >&2; return 1; }
  mapfile -t own < <(config_files "$source")
  # A config can declare its helpers so a warm checkout also sees additions.
  if [[ -f "$source/extra-files" ]]; then
    local -a helpers
    mapfile -t helpers < "$source/extra-files" || return 1
    set -- "${helpers[@]}"
  fi
  note=$(git -C "$checkout" rev-parse --path-format=absolute --git-path fastgate-bench-config) || return 1
  mapfile -t removed < <(retired_files "$note" "${own[@]}")
  if (( ${#removed[@]} )); then
    git -C "$checkout" rm -q --ignore-unmatch -- "${removed[@]}" || return 1
  fi
  for file in "${own[@]}"; do
    mkdir -p "$(dirname "$checkout/$file")" && cp "$source/$file" "$checkout/$file" || return 1
  done
  for file in "$@"; do cp "$CONFIGS/files/$file" "$checkout/$file" || return 1; done
  if (( ${#removed[@]} )) || [[ -n $(git -C "$checkout" status --porcelain --ignored -- "${own[@]}" "$@") ]]; then
    git -C "$checkout" add -f "${own[@]}" "$@"
    git -C "$checkout" -c user.name=fastgate-bench -c user.email=bench@localhost \
      commit -q --no-verify -m "fastgate config for the benchmark" -- "${own[@]}" "${removed[@]}" "$@" || return 1
  fi
  printf '%s\n' "$repo" "$@" > "$note"
  printf '%s\n' "${own[@]}" > "$note.files"
}

# The config a tool runs: <repo> for fastgate and for the own commands, <repo>-<label> for fastgate-<label>.
config_name() {         # $1 = repo, $2 = tool
  local label=${2#fastgate}
  is_fastgate "$2" || label=''
  label=${label%-nocache}
  printf '%s\n' "$1$label"
}

# An adapter's run_tool ends its `case` with this. A `case` without a match exits 0, so an unknown tool
# would be the fastest pass of all.
no_tool() { echo "$REPO: the adapter knows no tool $1" >&2; return 64; }

# phase build|test <command…> — run one part of an own command and note its milliseconds for the sample.
phase() {
  local name=$1 start end rc=0; shift
  start=$(date +%s%3N)
  "$@" || rc=$?
  end=$(date +%s%3N)
  printf '%s %s\n' "$name" "$(( end - start ))" >> "${BENCH_PHASES:-/dev/null}"
  return "$rc"
}

# Two fastgate tools share one config: `fastgate` runs with result reuse (--cache), and
# `fastgate-nocache` runs every selected target fresh. Each has its own checkout and home.
# An adapter may add labelled variants, such as `fastgate-canary` with its own config: every
# `fastgate-*` tool is fastgate, and each runs with --cache unless its name ends in -nocache.
# A name ending in -shadow runs with --cache-shadow instead: every target runs fresh, and each target's
# JSON row records whether a verified pass would have let the run skip it.
# Rust targets reuse passes by default since 0.1.204, so a fresh run must say --no-cache. The cold
# cell is always fresh. With AS_USER it keeps --cache: its home is empty, so it can reuse nothing, and it
# pays for saving its passes as a user's first run does. The truth cell is the fresh run that a
# broken-edit run is judged by. CELL and AS_USER are plain shell variables of the runner, never exported,
# because a pass key may hold the whole environment, and the cell's name would split it.
is_fastgate() { [[ $1 == fastgate || $1 == fastgate-* ]]; }
fastgate_cache_flag() { # $1 = tool
  is_fastgate "$1" || return 0
  case $1:${CELL:-} in
    *-shadow:*) echo --cache-shadow ;;
    *-nocache:*|*:truth) echo --no-cache ;;
    *:cold) if [[ -n ${AS_USER:-} ]]; then echo --cache; else echo --no-cache; fi ;;
    *) echo --cache ;;
  esac
}

# Common fastgate settings: a per-tool home, and RAM scratch space on /dev/shm, because
# Ubuntu's /tmp is on disk and fastgate refuses a scratch root that is not tmpfs (FG8011).
fastgate_env() {        # $1 = cache home
  export FASTGATE_HOME="$1/fastgate" FASTGATE_TMPFS_DIR=/dev/shm
  fastgate_reserve
}

# Write a file only when its content changes: fastgate keys a config outside the checkout by inode, size and
# mtime, so rewriting the same bytes before every run defeated result reuse.
write_changed() {       # $1 = file, $2 = its text
  [[ -f $1 && $(cat "$1") == "$2" ]] || printf '%s\n' "$2" > "$1"
}

# The default reserve keeps 25% of the threads free. The own commands use every thread of the
# machine, so fastgate gets every thread too. fastgate reads the reserve only from its home.
# FG_RAM_BUDGET (such as 14GiB) lets fastgate place native Cargo builds in RAM; unset keeps them on disk.
fastgate_reserve() {
  local want=$'reserve:\n  cpu: 0\nvulnerabilities:\n  enabled: false'
  if [[ $(realpath -m "${FASTGATE_HOME:?}") == "$(realpath -m "$HOME/.fastgate")" ]]; then
    echo "refusing to write the real fastgate home $FASTGATE_HOME" >&2; return 1
  fi
  [[ -z ${FG_RAM_BUDGET:-} ]] || want+=$'\nram:\n  budget: '$FG_RAM_BUDGET
  mkdir -p "$FASTGATE_HOME" && write_changed "$FASTGATE_HOME/fastgate.yaml" "$want"
}

# fastgate checks what an agent's change reaches: the uncommitted changes when there are any,
# otherwise every default target; `fastgate` reuses verified passes, `fastgate-nocache` does not.
# make_cold empties the cache home, which deletes the reserve file, so write it again just
# before every run.
fastgate_run() {        # $1 = tool
  local cache; cache=$(fastgate_cache_flag "$1")
  fastgate_reserve || return 1
  # The runner starts every sample in a new systemd scope, which sets a new INVOCATION_ID. A Rust
  # target's pass key holds fastgate's whole environment, so before 0.1.212, which strips it, no run
  # could match the last one; a shell an agent types into has no such variable.
  unset INVOCATION_ID
  # An adapter whose tool keeps a cache of its own, such as Go, turns it off here for the truth run.
  if [[ ${CELL:-} == truth ]] && declare -F truth_env >/dev/null; then truth_env; fi
  if [[ ${CELL:-} != truth && ${CELL:-} != broken-plain ]] && tree_dirty; then
    fastgate run --json --no-fail-fast $cache --changed HEAD
  else
    fastgate run --json --no-fail-fast $cache
  fi
}

tree_dirty() { [[ -n $(git status --porcelain --untracked-files=no) ]]; }


# A toolchain manager may supply the commands in both preflight and timed runs.
bench_exec() { "$@"; }
