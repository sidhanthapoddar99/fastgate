# The size and pointer rules share the checkout inventory and the brief's exceptions.

# Tracked and unignored untracked files in Git. Outside Git, omit build output.
source_check_files() {
  if [[ $(git rev-parse --is-inside-work-tree 2>/dev/null) == true ]]; then
    git ls-files -z -co --exclude-standard -- ctl apps scripts docker | sort -zu
  else
    local path
    local -a present=()
    for path in ctl apps scripts docker; do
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
  local pattern='references/[0-9]{2}[a-z]?_[a-z0-9-]+\.md|data/(tasks|todo)/[0-9]{4}-'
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
