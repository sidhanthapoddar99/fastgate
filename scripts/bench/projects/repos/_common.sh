# Helpers every adapter sources. CONFIGS is exported by the runner (or the prep scripts).

# An adapter's breaks (broken.py says what each holds). Declared here, so that an adapter without one
# gives an empty answer and not a Bash error.
declare -gA BREAK_FILE=() BREAK_LINE=() BREAK_FIND=() BREAK_WHOLE=() BREAK_CASE=()
declare -ga BREAKS=() MORE_TOOLS=()

# A config has two forms, and the version of the fastgate that is measured picks one:
#   toml  below 0.9.0: fastgate.toml, .fastgate/boundaries/*.toml and .fastgate/reads.toml
#   yaml  from 0.9.0 on: .fastgate/fastgate.yaml and the files in its folders
# Both lie in the same configs/<name>/, so one harness measures an older fastgate beside a new one.
declare -gA CONFIG_MAIN=([toml]=fastgate.toml [yaml]=.fastgate/fastgate.yaml)

# Set CONFIG_FORM for the fastgate on PATH. The harness hands it over as a plain shell variable, like CELL,
# so that no timed run starts fastgate to ask and no pass key holds it.
config_form() {
  [[ -z ${CONFIG_FORM:-} ]] || return 0
  local version
  version=$(fastgate --version) || { echo "no fastgate on PATH says its version, so its config is unknown" >&2; return 1; }
  version=${version#fastgate }
  if [[ $(printf '%s\n' 0.9.0 "$version" | sort -V | head -n 1) == 0.9.0 ]]; then CONFIG_FORM=yaml; else CONFIG_FORM=toml; fi
}

# config_files <folder of configs/, or checkout> — every config file there in this fastgate's form, one a line: its
# path in a checkout, a tab, and its path in the folder. The two differ for one file: .fastignore holds for both
# forms, unless a .fastignore-0.9 lies beside it. The new form takes that one, because it names there the docs that
# count, which the old form names in a boundary.
config_files() {
  local root=$1 file ignore=.fastignore
  config_form || return 1
  local -a found=()
  case $CONFIG_FORM in
    toml) found=("$root"/fastgate.toml "$root"/.fastgate/boundaries/*.toml "$root"/.fastgate/reads.toml) ;;
    yaml)
      [[ ! -f $root/.fastignore-0.9 ]] || ignore=.fastignore-0.9
      [[ ! -d $root/.fastgate ]] || mapfile -t found < <(
        find -L "$root/.fastgate" -path "$root/.fastgate/local" -prune -o -type f ! -path "$root/.fastgate/boundaries/*.toml" \
          ! -path "$root/.fastgate/reads.toml" -print | LC_ALL=C sort) ;;
  esac
  for file in "${found[@]}"; do
    [[ ! -f $file ]] || printf '%s\t%s\n' "${file#"$root"/}" "${file#"$root"/}"
  done
  [[ ! -f $root/$ignore ]] || printf '%s\t%s\n' .fastignore "$ignore"
}

# retired_files <checkout> <note> <the new config's paths…> — the files that an earlier install put in this
# checkout and that the new config does not hold, one a line. A file of the project's own is never among them.
retired_files() {
  local checkout=$1 note=$2 old; shift 2
  local -A stays=()
  for old in "$@"; do stays[$old]=1; done
  if [[ -f $note.files ]]; then
    while IFS= read -r old; do
      case $old in
        *..*) ;;
        fastgate.toml|.fastignore|.fastgate/*) [[ -n ${stays[$old]:-} ]] || printf '%s\n' "$old" ;;
      esac
    done < "$note.files"
  elif [[ -f $note ]]; then
    # The first receipts recorded only the config's name. The installer's own commit says what it owns.
    for old in "$checkout"/.fastgate/boundaries/*.toml "$checkout"/{.fastignore,.fastgate/.fastignore,.fastgate/reads.toml}; do
      [[ -f $old && -z ${stays[${old#"$checkout"/}]:-} ]] || continue
      old=${old#"$checkout"/}
      [[ $(git -C "$checkout" log -1 --format='%an %s' -- "$old") != 'fastgate-bench fastgate config for the benchmark' ]] ||
        printf '%s\n' "$old"
    done
  fi
}

# Put the repo's fastgate config at the checkout root, where fastgate reads every path from, and
# commit it in this checkout (a local commit on the instance only). An untracked or ignored config
# is missing from HEAD, so `fastgate run --changed HEAD` sees "no earlier input state" for it and
# selects every target, which would turn every edit into a full run. Worktrees made from this
# checkout's HEAD carry the commit, so calling this again there commits nothing.
# Extra files a config's commands need in the checkout, such as a retry reporter, go in with it:
# an untracked file would count as a change. $3... = files under $CONFIGS/files/ to copy to the root.
# It notes the config's name and the extra files in the checkout's Git folder, so the runner can prove
# before every run that the checkout still holds what configs/ holds now, and install it again if not.
install_config() {      # $1 = checkout, $2 = the config's name, $3... = extra files
  local checkout=$1 repo=$2 at from; shift 2
  local source="$CONFIGS/$repo" note
  local -a own=() kept=() removed=()
  config_form || return 1
  [[ -f $source/${CONFIG_MAIN[$CONFIG_FORM]} ]] ||
    { echo "missing or historical config: $repo has no ${CONFIG_MAIN[$CONFIG_FORM]}, which this fastgate reads" >&2; return 1; }
  while IFS=$'\t' read -r at from; do own+=("$at") kept+=("$source/$from"); done < <(config_files "$source")
  # A config can declare its helpers so a warm checkout also sees additions.
  if [[ -f "$source/extra-files" ]]; then
    local -a helpers
    mapfile -t helpers < "$source/extra-files" || return 1
    set -- "${helpers[@]}"
  fi
  note=$(git -C "$checkout" rev-parse --path-format=absolute --git-path fastgate-bench-config) || return 1
  mapfile -t removed < <(retired_files "$checkout" "$note" "${own[@]}")
  if (( ${#removed[@]} )); then
    git -C "$checkout" rm -q --ignore-unmatch -- "${removed[@]}" || return 1
  fi
  for at in "${!own[@]}"; do
    mkdir -p "$(dirname "$checkout/${own[at]}")" && cp "${kept[at]}" "$checkout/${own[at]}" || return 1
  done
  for from in "$@"; do cp "$CONFIGS/files/$from" "$checkout/$from" || return 1; done
  if (( ${#removed[@]} )) || [[ -n $(git -C "$checkout" status --porcelain --ignored -- "${own[@]}" "$@") ]]; then
    git -C "$checkout" add -f "${own[@]}" "$@"
    git -C "$checkout" -c user.name=fastgate-bench -c user.email=bench@localhost \
      commit -q --no-verify -m "fastgate config for the benchmark" -- "${own[@]}" "${removed[@]}" "$@" || return 1
  fi
  printf '%s\n' "$repo" "$@" > "$note"
  printf '%s\n' "${own[@]}" > "$note.files"
}

# The config a tool runs: <repo> for fastgate and for the own commands, <repo>-long for fastgate-long,
# which is the hand-made config that the short one replaces.
config_name() {         # $1 = repo, $2 = tool
  local label=${2#fastgate}
  is_fastgate "$2" || label=''
  label=${label%-nocache}
  printf '%s\n' "$1$label"
}
is_long() { [[ $1 == fastgate-long || $1 == fastgate-long-* ]]; }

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
# A name ending in -shadow or a profile arm runs with --cache-shadow instead: every target runs fresh, and each
# target's JSON row records whether a verified pass would have let the run skip it.
# Rust targets reuse passes by default since 0.1.204, so a fresh run must say --no-cache. The cold
# cell is always fresh. With AS_USER it keeps --cache: its home is empty, so it can reuse nothing, and it
# pays for saving its passes as a user's first run does. The truth cell is the fresh run that a
# broken-edit run is judged by. CELL and AS_USER are plain shell variables of the runner, never exported,
# because a pass key may hold the whole environment, and the cell's name would split it.
is_fastgate() { [[ $1 == fastgate || $1 == fastgate-* ]]; }
fastgate_cache_flag() { # $1 = tool
  is_fastgate "$1" || return 0
  case $1:${CELL:-} in
    *-shadow:*|fastgate-arm-*:*) echo --cache-shadow ;;
    *-nocache:*|*:truth) echo --no-cache ;;
    *:cold) if [[ -n ${AS_USER:-} ]]; then echo --cache; else echo --no-cache; fi ;;
    *) echo --cache ;;
  esac
}

# Common fastgate settings: a per-tool home, and RAM scratch space on /dev/shm, because
# Ubuntu's /tmp is on disk and fastgate refuses a scratch root that is not tmpfs (FG8011).
fastgate_env() {        # $1 = cache home, $2 = tool (needed only by an arm)
  export FASTGATE_HOME="$1/fastgate" FASTGATE_TMPFS_DIR=/dev/shm
  fastgate_reserve "${2:-}"
}

# An arm is a tool named fastgate-arm-*: the same project config as its siblings, and a home whose
# fastgate.toml adds the arm's own $CONFIGS/homes/<tool>.toml. Both the home and the tool must name
# the same arm, so one arm's profile never lands in another's home. The user's real home is refused.
# Only a fastgate below 0.9.0 has arms: since then a home holds nothing that can change a result, and so no
# build profile. Two profiles are then two configs, `<repo>` and `<repo>-<label>`, each with a languages/rust.yaml.
fastgate_home_allowed() { # $1 = tool
  local owner; owner=$(basename "$(dirname "${FASTGATE_HOME:?}")")
  if [[ $(realpath -m "$FASTGATE_HOME") == "$(realpath -m "$HOME/.fastgate")" ]]; then
    echo "refusing to write the real fastgate home $FASTGATE_HOME" >&2; return 1
  fi
  if [[ $1 == fastgate-arm-* || $owner == fastgate-arm-* ]] && [[ $1 != "$owner" ]]; then
    echo "refusing to write $FASTGATE_HOME for ${1:-an unnamed tool}: each arm has its own home" >&2; return 1
  fi
}

# Write a file only when its content changes: fastgate keys a config outside the checkout by inode, size and
# mtime, so rewriting the same bytes before every run defeated result reuse.
write_changed() {       # $1 = file, $2 = its text
  [[ -f $1 && $(cat "$1") == "$2" ]] || printf '%s\n' "$2" > "$1"
}

# The default reserve keeps 25% of the threads free. The own commands use every thread of the
# machine, so fastgate gets every thread too. fastgate reads the reserve only from its home.
# FG_RAM_BUDGET (such as 14GiB) lets fastgate place native Cargo builds in RAM; unset keeps them on disk.
fastgate_reserve() {    # $1 = tool
  local tool=${1:-} want
  fastgate_home_allowed "$tool" && config_form && mkdir -p "$FASTGATE_HOME" || return 1
  if [[ $CONFIG_FORM == yaml ]]; then
    [[ $tool != fastgate-arm-* ]] || { echo "$tool: a profile arm needs a fastgate below 0.9.0" >&2; return 1; }
    want=$'reserve:\n  cpu: 0\nvulnerabilities:\n  enabled: false'
    [[ -z ${FG_RAM_BUDGET:-} ]] || want+=$'\nram:\n  budget: '$FG_RAM_BUDGET
  else
    want=$'[reserve]\ncpu = "0"\n[vulnerabilities]\nenabled = false'
    [[ -z ${FG_RAM_BUDGET:-} ]] || want+=$'\n[builds]\nram-budget = "'$FG_RAM_BUDGET'"'
    if [[ $tool == fastgate-arm-* ]]; then want+=$'\n'$(cat "$CONFIGS/homes/$tool.toml") || return 1; fi
  fi
  write_changed "$FASTGATE_HOME/fastgate.$CONFIG_FORM" "$want"
}

# fastgate checks what an agent's change reaches: the uncommitted changes when there are any,
# otherwise every default target; `fastgate` reuses verified passes, `fastgate-nocache` does not.
# make_cold empties the cache home, which deletes the reserve file, so write it again just
# before every run.
fastgate_run() {        # $1 = tool
  local cache; cache=$(fastgate_cache_flag "$1")
  fastgate_reserve "$1" || return 1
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
