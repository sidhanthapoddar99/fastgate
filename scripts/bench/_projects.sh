# Where a benchmark's projects come from. Source this file.

# private_sources — one line per project whose source is not public: <repo> TAB <commit> TAB <checkout>.
# $BENCH_PRIVATE_DIR/sources.txt names the repos and their git checkouts, and each repo's adapter the commit.
private_sources() {
  local dir=${BENCH_PRIVATE_DIR:-} repo checkout commit
  [[ -n $dir && -f $dir/sources.txt ]] || return 0
  while read -r repo checkout || [[ -n $repo ]]; do
    [[ -n $repo && $repo != \#* ]] || continue
    [[ $checkout == /* ]] || checkout=$dir/$checkout
    checkout=$(cd "$checkout" && pwd) || { echo "$dir/sources.txt: no checkout for $repo" >&2; return 1; }
    commit=$(BENCH_COMMON=$BENCH_DIR/projects/repos/_common.sh BENCH_PRIVATE_DIR=$dir \
      bash -c 'source "$1" && printf %s "$COMMIT"' _ "$dir/repos/$repo.sh") || return 1
    [[ -n $commit ]] || { echo "$dir/repos/$repo.sh sets no COMMIT" >&2; return 1; }
    printf '%s\t%s\t%s\n' "$repo" "$commit" "$checkout"
  done < "$dir/sources.txt"
}

# plan_file <plan> — the plan's path: a file, or a name in plans/ here or in $BENCH_PRIVATE_DIR.
plan_file() {
  local dir found=()
  if [[ -f $1 ]]; then realpath "$1"; return; fi
  for dir in "$BENCH_DIR" ${BENCH_PRIVATE_DIR:+"$BENCH_PRIVATE_DIR"}; do
    [[ ! -f $dir/plans/${1%.json}.json ]] || found+=("$dir/plans/${1%.json}.json")
  done
  (( ${#found[@]} == 1 )) || { echo "${#found[@]} plans named $1, not one" >&2; return 1; }
  printf '%s\n' "${found[0]}"
}
