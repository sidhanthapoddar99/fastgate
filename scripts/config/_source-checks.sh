# The size and pointer rules share the checkout inventory and the brief's exceptions.

# Tracked and unignored untracked files in Git. Outside Git, omit build output.
source_check_files() {
  if [[ $(git rev-parse --is-inside-work-tree 2>/dev/null) == true ]]; then
    git ls-files -z -co --exclude-standard -- ctl apps fastgate scripts docker | sort -zu
  else
    local path
    local -a present=()
    for path in ctl apps fastgate scripts docker; do
      if [[ -e $path || -L $path ]]; then present+=("$path"); fi
    done
    if (( ${#present[@]} )); then
      find "${present[@]}" \( -name node_modules -o -name .git -o -name .worktrees -o -name target -o -name .venv \) -prune -o -type f -print0 \
        | sort -zu
    fi
  fi
}

source_check_candidates() {
  local file
  source_candidates=() pointer_candidates=()
  while IFS= read -r -d '' file; do
    [[ -f $file ]] || continue
    if [[ $file != *.md ]] && ! exception_recorded "doc-pointer $file"; then
      pointer_candidates+=("$file")
    fi
    case "$file" in
      docker/*|*/generated/*|*.gen.*|*.d.ts|*.min.js) ;;
      ctl|*.py|*.ts|*.tsx|*.js|*.jsx|*.mjs|*.rs|*.go|*.sh|*.css) source_candidates+=("$file") ;;
    esac
  done < "$1"
}

check_source_sizes() {
  local limit=500 size file text index long=0 count=${#source_candidates[@]}
  local -a rows=()
  if (( count )); then
    if ! text=$(printf '%s\0' "${source_candidates[@]}" | QUOTING_STYLE=shell-escape-always wc -l --files0-from=-); then
      could_not_run "could not count source lines"; return
    fi
    # wc keeps input order and escapes embedded newlines in filenames. Its final total, if any,
    # is outside the file rows.
    mapfile -t rows <<< "$text"
    if (( ${#rows[@]} != count && ${#rows[@]} != count + 1 )); then
      could_not_run "could not interpret the source line counts"; return
    fi
    for (( index=0; index<count; index++ )); do
      if [[ ! ${rows[index]} =~ ^[[:blank:]]*([0-9]+)[[:blank:]] ]]; then
        could_not_run "could not interpret the source line count for ${source_candidates[index]}"; return
      fi
      size=${BASH_REMATCH[1]}
      (( size > limit )) || continue
      file=${source_candidates[index]}
      exception_recorded "size-cap $file" && continue
      warn "$file has $size lines — consider a split, or record 'size-cap $file' in AGENTS.md"
      long=$((long + 1))
    done
  fi
  if (( long )); then say "  $long file(s) over $limit lines (a warning; the check still passes)"
  else pass "no source file over $limit lines"; fi
}

check_doc_pointers() {
  local output=$1 file line rest
  local pattern='(references|optimizations)/[0-9]{2}[a-z]?_[a-z0-9-]+\.md|data/(tasks|todo)/[0-9]{4}-'
  if (( ${#pointer_candidates[@]} )); then
    # xargs limits argv size. grep's exit 1 means it read the files and found no match.
    if ! printf '%s\0' "${pointer_candidates[@]}" | xargs -0 -r bash -c \
      'grep -nIHEZ -- "$@" || [[ $? == 1 ]]' doc-pointers "$pattern" > "$output"; then
      could_not_run "could not scan source for doc pointers"
    fi
    while IFS= read -r -d '' file; do
      if ! IFS=: read -r line rest || [[ ! $line =~ ^[0-9]+$ ]]; then
        could_not_run "could not interpret the doc pointer match for $file"; return
      fi
      fail "$file:$line names a doc page or tracker issue — write the rule into the comment instead"
    done < "$output"
  fi
  pass "no code, script or compose file names a doc page or tracker issue"
}

# Whether $1 is code that must hold one execution path for every platform: the run engine, the
# queue outside its machine layer and its disk probe, and the whole CLI. Each of them reaches a
# platform only through exec's isolation backends, base, or the queue's machine module.
platform_fork_scoped() {
  case "$1" in
    fastgate/crates/engine/queue/src/machine/*|fastgate/crates/engine/queue/src/disk.rs) return 1 ;;
    fastgate/crates/engine/run/src/*.rs|fastgate/crates/engine/queue/src/*.rs) return 0 ;;
    fastgate/crates/interface/cli/src/*.rs) return 0 ;;
  esac
  return 1
}

# Fails a line of scoped code that forks on the platform: `target_os`, `target_family`, or a cfg
# naming `unix` or `windows`, in any spelling. A comment does not fork. One form is test-only: a
# test module gated with exactly `#[cfg(all(test, target_os = "linux"))]`, which drives Linux
# backends from tests that need /proc and /bin/sh; that form on anything but a module declaration
# fails. The file $2 lists '<count> <path>' for forks not yet moved behind a backend; a listed file
# must hold exactly its count, so the list only shrinks.
check_platform_forks() {
  local output=$1 allowance=$2 file line rest count path next
  local pattern='target_os|target_family|cfg(_attr)?!?\(.*\b(unix|windows)\b'
  local module='^[[:blank:]]*(pub(\([a-z:_ ]+\))?[[:blank:]]+)?mod[[:blank:]]+[A-Za-z_][A-Za-z0-9_]*[[:blank:]]*[;{]'
  local -a scoped=()
  local -A allowed=() found=()
  if [[ -e $allowance ]]; then
    while read -r count path; do
      [[ -z $count || $count == \#* ]] && continue
      if [[ ! $count =~ ^[0-9]+$ || -z $path ]]; then
        could_not_run "could not interpret the platform fork allowance line '$count $path'"; return
      fi
      allowed[$path]=$count
    done < "$allowance"
  fi
  for file in "${source_candidates[@]}"; do
    platform_fork_scoped "$file" && scoped+=("$file")
  done
  if (( ${#scoped[@]} )); then
    if ! printf '%s\0' "${scoped[@]}" | xargs -0 -r bash -c \
      'grep -nIHZE -- "$0" "$@" || [[ $? == 1 ]]' "$pattern" > "$output"; then
      could_not_run "could not scan source for platform forks"; return
    fi
    while IFS= read -r -d '' file; do
      if ! IFS=: read -r line rest || [[ ! $line =~ ^[0-9]+$ ]]; then
        could_not_run "could not interpret the platform fork match for $file"; return
      fi
      [[ $rest =~ ^[[:blank:]]*// ]] && continue
      if [[ $rest =~ ^[[:blank:]]*\#\[cfg\(all\(test,\ (target_os\ =\ \"linux\"|unix)\)\)\][[:blank:]]*$ ]]; then
        next=$(sed -n "$((line + 1))p" -- "$file") || { could_not_run "could not read $file"; return; }
        [[ $next =~ $module ]] && continue
        fail "$file:$line gates something other than a test module with a test form — the Linux and Unix test forms are for test modules only"
        continue
      fi
      found[$file]=$(( ${found[$file]:-0} + 1 ))
      [[ -n ${allowed[$file]:-} ]] && continue
      fail "$file:$line forks on the platform — reach the platform through exec's isolation backends or the queue's machine module"
    done < "$output"
  fi
  for path in "${!allowed[@]}"; do
    count=${found[$path]:-0}
    if (( count > allowed[$path] )); then
      fail "$path forks on the platform $count times, over its allowance of ${allowed[$path]} in $allowance"
    elif (( count < allowed[$path] )); then
      fail "$path forks on the platform $count times, under its allowance of ${allowed[$path]} — lower it in $allowance"
    fi
  done
  pass "no run, queue or CLI code forks on the platform beyond its recorded allowance"
}

# The one file allowed to start git by name: the fixture git every test uses. Product code asks git
# through the workspace crate, which names the program another way.
GIT_FIXTURE_HELPER=fastgate/crates/shared/base/src/test_git.rs

# Fails Rust that starts git by name, `Command::new("git")` or a path ending in `/git`, anywhere but
# the fixture helper. A test's git that inherits a hook's or `git bisect run`'s `GIT_DIR` writes into
# the caller's repository, so every test reaches git through the helper, which clears that.
check_git_launches() {
  local output=$1 file line rest
  local pattern='Command::new\([[:space:]]*(if [^"]*)?"([^"]*/)?git(\.exe)?"'
  local -a rust=()
  for file in "${source_candidates[@]}"; do
    [[ $file == fastgate/*.rs && $file != "$GIT_FIXTURE_HELPER" ]] && rust+=("$file")
  done
  if (( ${#rust[@]} )); then
    if ! printf '%s\0' "${rust[@]}" | xargs -0 -r bash -c \
      'grep -nIHEZ -- "$@" || [[ $? == 1 ]]' git-launches "$pattern" > "$output"; then
      could_not_run "could not scan Rust for git launches"; return
    fi
    while IFS= read -r -d '' file; do
      if ! IFS=: read -r line rest || [[ ! $line =~ ^[0-9]+$ ]]; then
        could_not_run "could not interpret the git launch match for $file"; return
      fi
      fail "$file:$line starts git by name — a test starts it through fastgate_base::test_git, which keeps a caller's GIT_DIR away"
    done < "$output"
  fi
  # The helper's command clears the environment and then sets its own isolation; an env_clear()
  # later in the same statement wipes that isolation out again.
  if (( ${#rust[@]} )); then
    if ! awk '
      FNR == 1 { open = 0 }
      /test_git::command\(/ { open = 1; $0 = substr($0, index($0, "test_git::command(")) }
      open && /env_clear\(\)/ { printf "%s:%d\n", FILENAME, FNR }
      /;/ { open = 0 }
    ' "${rust[@]}" > "$output"; then
      could_not_run "could not scan Rust for a cleared fixture git"; return
    fi
    while IFS=: read -r file line; do
      fail "$file:$line clears the fixture git's environment — drop env_clear(), test_git::command already starts from an empty one"
    done < "$output"
  fi
  pass "every test starts git through the fixture helper"
}

# The product's code, schemas and skill: tracked and unignored untracked files. Outside Git, every
# file below them but build output.
product_text_files() {
  local -a roots=(fastgate/crates fastgate/schemas plugins/fastgate) present=()
  local root
  if [[ $(git rev-parse --is-inside-work-tree 2>/dev/null) == true ]]; then
    git ls-files -z -co --exclude-standard -- "${roots[@]}"
  else
    for root in "${roots[@]}"; do [[ -e $root ]] && present+=("$root"); done
    (( ${#present[@]} )) || return 0
    find "${present[@]}" \( -name node_modules -o -name target -o -name .venv \) -prune -o -type f -print0
  fi
}

# Fails a line of the product's code, schemas or skill that names this repository's command `ctl`
# as a word, the project-setup template, or one of that template's scripts. fastgate must work in a
# project that has none of them, so even an example there reads as a dependency. A word that only
# contains ctl, such as sysctl or launchctl, is not the command. Test files may name them.
check_tool_names() {
  local output=$1 file line match
  local pattern='(^|[^A-Za-z0-9_-])ctl([^A-Za-z0-9_-]|$)|project-setup|landing\.sh|versions\.sh|migrate-test\.sh|scripts/common/'
  local -a files=()
  if ! product_text_files > "$output"; then
    could_not_run "could not list the product's files for the ctl name check"; return
  fi
  while IFS= read -r -d '' file; do
    # A test file may name them: a test folder, a tests.rs module, or a *.test.* file.
    [[ $file =~ (^|/)tests(/|\.rs$)|_tests\.rs$|\.test\.[a-z]+$ ]] && continue
    [[ -f $file ]] && files+=("$file")
  done < "$output"
  if (( ${#files[@]} )); then
    # -o prints each match as 'file\0line:match'. grep's exit 1 means it found none.
    if ! printf '%s\0' "${files[@]}" | xargs -0 -r bash -c \
      'grep -noIHEZ -- "$0" "$@" || [[ $? == 1 ]]' "$pattern" > "$output"; then
      could_not_run "could not scan the product's files for ctl names"; return
    fi
    while IFS= read -r -d '' file; do
      if ! IFS=: read -r line match || [[ ! $line =~ ^[0-9]+$ ]]; then
        could_not_run "could not interpret the ctl name match for $file"; return
      fi
      fail "$file:$line names '${match//[^A-Za-z0-9_.\/-]/}' — fastgate's code and skill never name ctl, project-setup or its scripts; name the project's own command"
    done < "$output"
  fi
  pass "no product code, schema or skill file names ctl, project-setup or its scripts"
}
