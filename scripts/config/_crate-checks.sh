# The Rust workspace's crate rules, sourced by config/check.sh: every dependency edge between workspace
# packages is listed in the allowed-edges file, and no crate re-exports another workspace crate's items,
# because a re-export lets a third crate use an edge the file does not list. Each function reports
# through check.sh's fail and could_not_run.

CRATE_WORKSPACE=apps/fastgate
CRATE_EDGES_FILE=apps/fastgate/crates/dependencies.toml

# crate_metadata — cargo metadata for the workspace, members only and without the network. Prints the
# JSON; returns 1 when cargo is missing or cannot read the workspace.
crate_metadata() {
  require_tools cargo jq || return 1
  (cd "$CRATE_WORKSPACE" && cargo metadata --format-version 1 --no-deps --offline --locked) \
    || { err "cargo metadata failed in $CRATE_WORKSPACE"; return 1; }
}

# crate_edges_read <file> — fills the caller's associative array `allowed` with one entry per package:
# the space-separated packages it may depend on, or "*" for any. One line per package,
# `<package> = ["<dep>", …]`; a line in any other shape fails, because a misread line would allow
# or forbid edges nobody wrote.
crate_edges_read() {
  local file=$1 n=0 line key list item
  local -a items
  while IFS= read -r line || [[ -n $line ]]; do
    (( ++n ))
    line=${line%%#*}
    [[ $line =~ ^[[:space:]]*$ ]] && continue
    if [[ ! $line =~ ^[[:space:]]*([A-Za-z0-9_-]+)[[:space:]]*=[[:space:]]*\[([^]]*)\][[:space:]]*$ ]]; then
      fail "$file:$n: cannot read this line — write \`<package> = [\"<dep>\", …]\` on one line"; continue
    fi
    key=${BASH_REMATCH[1]}; list=${BASH_REMATCH[2]}
    [[ -v allowed[$key] ]] && { fail "$file:$n: $key is listed twice"; continue; }
    allowed[$key]=''
    IFS=, read -r -a items <<< "$list"
    for item in "${items[@]}"; do
      [[ $item =~ ^[[:space:]]*$ ]] && continue
      if [[ $item =~ ^[[:space:]]*\"([A-Za-z0-9_*-]+)\"[[:space:]]*$ ]]; then
        allowed[$key]+=" ${BASH_REMATCH[1]}"
      else
        fail "$file:$n: cannot read '$item' — each entry is a quoted package name or \"*\""
      fi
    done
  done < "$file"
}

# check_crate_edges <metadata json> — every edge between workspace packages, of every kind and on every
# platform, is in the allowed-edges file, and every workspace package has a line there. A path
# dependency is matched to the member by its folder, so a registry crate with a member's name is not
# taken for the member.
check_crate_edges() {
  local metadata=$1 pkg dep kind target what
  local -A allowed=() member=()
  [[ -f $CRATE_EDGES_FILE ]] || { fail "$CRATE_EDGES_FILE is missing — it lists the dependency edges each workspace package may have"; return; }
  crate_edges_read "$CRATE_EDGES_FILE"
  while IFS= read -r pkg; do
    member[$pkg]=1
    [[ -v allowed[$pkg] ]] || fail "$CRATE_EDGES_FILE: workspace package $pkg has no line — add one listing the packages it may depend on"
  done < <(jq -r '.packages[].name' <<< "$metadata")
  for pkg in "${!allowed[@]}"; do
    [[ -v member[$pkg] ]] || fail "$CRATE_EDGES_FILE: $pkg is not a workspace package — remove its line"
  done
  while IFS=$'\t' read -r pkg dep kind target; do
    [[ $dep == "$pkg" ]] && continue
    [[ " ${allowed[$pkg]-} " == *" * "* || " ${allowed[$pkg]-} " == *" $dep "* ]] && continue
    what=$kind; [[ -n $target ]] && what+=", $target"
    fail "$pkg depends on $dep ($what), an edge $CRATE_EDGES_FILE does not allow — remove the dependency, or add it to $pkg's line if the layering allows it"
  done < <(jq -r '
    (.packages | map({key: (.manifest_path | sub("/Cargo.toml$"; "")), value: .name}) | from_entries) as $dirs
    | .packages[] | .name as $pkg | .dependencies[]
    | select(.path != null and ($dirs[.path] != null))
    | [$pkg, $dirs[.path], (.kind // "normal"), (.target // "")] | @tsv' <<< "$metadata")
}

# check_crate_reexports <metadata json> — no `pub use` in a crate's src/ names another workspace
# crate. Narrower visibility such as pub(crate) stays inside the crate and is allowed.
check_crate_reexports() {
  local metadata=$1 dir lib names hits line
  while IFS=$'\t' read -r dir lib; do
    names=$(jq -r --arg own "$lib" '[.packages[].targets[] | select(.kind | index("lib")) | .name | select(. != $own)] | join("|")' <<< "$metadata")
    [[ -n $names && -d $dir/src ]] || continue
    hits=$(grep -rnE --include='*.rs' "^[[:space:]]*pub[[:space:]]+use[[:space:]]+(::)?\{?[[:space:]]*($names)\b" "$dir/src" || true)
    while IFS= read -r line; do
      if [[ -n $line ]]; then
        fail "${line#"$CTL_ROOT/"} — a crate never re-exports another crate's items; import from the owning crate where it is used"
      fi
    done <<< "$hits"
  done < <(jq -r '.packages[] | [(.manifest_path | sub("/Cargo.toml$"; "")), ([.targets[] | select(.kind | index("lib")) | .name][0] // "")] | @tsv' <<< "$metadata")
}
