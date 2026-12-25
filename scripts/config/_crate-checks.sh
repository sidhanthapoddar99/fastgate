# The Rust workspace's crate rules, sourced by config/check.sh: every dependency edge between workspace
# packages is listed in the allowed-edges file and every edge listed there is one a crate has, a crate
# depends only on crates listed above it there,
# nothing depends on a placeholder crate, and no crate re-exports another workspace crate's items,
# because a re-export lets a third crate use an edge the file does not list. Each function reports
# through check.sh's fail and could_not_run, and reports could-not-run whenever a tool it reads through
# fails, because a check that could not read its input never reports a pass.

CRATE_WORKSPACE=fastgate
CRATE_EDGES_FILE=fastgate/crates/dependencies.toml

# crate_metadata — cargo metadata for the workspace, members only and without the network. Prints the
# JSON; returns 1 when cargo is missing or cannot read the workspace.
crate_metadata() {
  require_tools cargo jq || return 1
  (cd "$CRATE_WORKSPACE" && cargo metadata --format-version 1 --no-deps --offline --locked) \
    || { err "cargo metadata failed in $CRATE_WORKSPACE"; return 1; }
}

# crate_edges_read <file> — fills the caller's associative arrays `allowed`, one entry per package: the
# space-separated packages it may depend on, or "*" for any; and `line_of`, the line each package is on.
# Sets the caller's `last_key` to the package on the last line. One line per package,
# `<package> = ["<dep>", …]`; a line in any other shape fails, because a misread line would allow or
# forbid edges nobody wrote.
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
    allowed[$key]=''; line_of[$key]=$n; last_key=$key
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

# crate_edges_layering — the file's own order is the layering: every package a line lists has its own
# line above that line, and "*" stands alone on the last line, because a crate that may reach any
# package sits on top. Reads the caller's `allowed`, `line_of` and `last_key`.
crate_edges_layering() {
  local key dep
  local -a deps
  for key in "${!allowed[@]}"; do
    read -r -a deps <<< "${allowed[$key]}"
    for dep in "${deps[@]}"; do
      if [[ $dep == '*' ]]; then
        [[ $key == "$last_key" && ${allowed[$key]} == ' *' ]] \
          || fail "$CRATE_EDGES_FILE:${line_of[$key]}: $key lists \"*\" — only the last line may, and only alone, because only the top crate may reach every package"
      elif [[ ! -v line_of[$dep] ]]; then
        fail "$CRATE_EDGES_FILE:${line_of[$key]}: $key lists $dep, which has no line in this file"
      elif (( line_of[$dep] >= line_of[$key] )); then
        fail "$CRATE_EDGES_FILE:${line_of[$key]}: $key lists $dep, whose line ${line_of[$dep]} is not above it — a crate depends only on crates listed above it; move $dep's line up if the layering allows it, or drop the edge"
      fi
    done
  done
}

# crate_edges_unused — every edge the file allows is one a package has, because an edge nobody uses lets
# a later dependency in without a look at the layering. Reads the caller's `allowed`, `line_of`,
# `member` and `used`.
crate_edges_unused() {
  local key dep
  local -a deps
  for key in "${!allowed[@]}"; do
    [[ -v member[$key] ]] || continue
    read -r -a deps <<< "${allowed[$key]}"
    for dep in "${deps[@]}"; do
      [[ $dep == '*' || -v used["$key $dep"] ]] \
        || fail "$CRATE_EDGES_FILE:${line_of[$key]}: $key lists $dep, but its Cargo.toml does not depend on it — remove it from the line"
    done
  done
}

# crate_is_placeholder <dir> — 0 when the package's src/ holds only lib.rs and that file holds nothing
# but comments, inner attributes and blank lines: a crate kept for a later stage that has no code yet.
# 1 when it holds code; 2 when its files could not be read.
crate_is_placeholder() {
  local dir=$1 files code
  [[ -d $dir/src ]] || return 1
  files=$(find "$dir/src" -type f) || return 2
  [[ $files == "$dir/src/lib.rs" ]] || return 1
  code=$(grep -cvE '^[[:space:]]*(//.*|#!\[.*\][[:space:]]*)?$' "$dir/src/lib.rs") || { (( $? == 1 )) || return 2; }
  (( code == 0 ))
}

# check_crate_edges <metadata json> — every edge between workspace packages, of every kind and on every
# platform, is in the allowed-edges file, the file lists no edge that no package has and each package
# below every package it may depend on, every workspace package has a line there, and no package
# depends on a placeholder crate, because a placeholder holds no code to use. A path dependency is matched to the member by its folder,
# so a registry crate with a member's name is not taken for the member.
check_crate_edges() {
  local metadata=$1 pkg dir dep kind target what members edges status last_key=''
  local -A allowed=() line_of=() member=() placeholder=() used=()
  [[ -f $CRATE_EDGES_FILE ]] || { fail "$CRATE_EDGES_FILE is missing — it lists the dependency edges each workspace package may have"; return; }
  members=$(jq -r '.packages[] | [.name, (.manifest_path | sub("/Cargo.toml$"; ""))] | @tsv' <<< "$metadata") \
    || { could_not_run "could not read the workspace packages from cargo metadata with jq — the crate dependency check did not run"; return; }
  [[ -n $members ]] || { could_not_run "cargo metadata lists no workspace package — the crate dependency check did not run"; return; }
  edges=$(jq -r '
    (.packages | map({key: (.manifest_path | sub("/Cargo.toml$"; "")), value: .name}) | from_entries) as $dirs
    | .packages[] | .name as $pkg | .dependencies[]
    | select(.path != null and ($dirs[.path] != null))
    | [$pkg, $dirs[.path], (.kind // "normal"), (.target // "")] | @tsv' <<< "$metadata") \
    || { could_not_run "could not read the dependency edges from cargo metadata with jq — the crate dependency check did not run"; return; }
  crate_edges_read "$CRATE_EDGES_FILE"
  crate_edges_layering
  while IFS=$'\t' read -r pkg dir; do
    member[$pkg]=1
    [[ -v allowed[$pkg] ]] || fail "$CRATE_EDGES_FILE: workspace package $pkg has no line — add one listing the packages it may depend on"
    status=0; crate_is_placeholder "$dir" || status=$?
    case $status in
      0) placeholder[$pkg]=1 ;;
      1) ;;
      *) could_not_run "could not read ${dir#"$CTL_ROOT/"}/src to tell whether $pkg is a placeholder crate" ;;
    esac
  done <<< "$members"
  for pkg in "${!allowed[@]}"; do
    [[ -v member[$pkg] ]] || fail "$CRATE_EDGES_FILE: $pkg is not a workspace package — remove its line"
  done
  while IFS=$'\t' read -r pkg dep kind target; do
    [[ -n $pkg && $dep != "$pkg" ]] || continue
    used["$pkg $dep"]=1
    what=$kind; [[ -n $target ]] && what+=", $target"
    if [[ -v placeholder[$dep] ]]; then
      fail "$pkg depends on $dep ($what), a placeholder crate whose src/ holds only a lib.rs with no code — remove the dependency until $dep holds code"
    fi
    [[ " ${allowed[$pkg]-} " == *" * "* || " ${allowed[$pkg]-} " == *" $dep "* ]] && continue
    fail "$pkg depends on $dep ($what), an edge $CRATE_EDGES_FILE does not allow — remove the dependency, or add it to $pkg's line if the layering allows it"
  done <<< "$edges"
  crate_edges_unused
}

# The re-export scanner, an awk program run over a crate's source files with `names` set to the
# space-separated names another workspace crate can have in this crate's code. It blanks comments and
# the insides of string and char literals, keeping line numbers, then reads each file whole, so a
# statement may span lines or follow an attribute on its line. It first collects the local aliases of
# another crate that a `use` or `extern crate` in the same file makes (`use fastgate_x as y;`,
# `use fastgate_x::m;`, and aliases of those aliases), then prints `<file>\t<line>\t<form>\t<name>` for
# each `pub use` whose path starts with a crate name or such an alias, each `pub extern crate` of one,
# and each `pub type`, `pub const` and `pub static` whose value starts with one. Restricted visibility
# such as pub(crate) is not `pub` followed by a space and is not matched.
# shellcheck disable=SC2016 # an awk program: its $ fields are awk's, not the shell's
CRATE_REEXPORT_AWK='
function ident(c) { return c ~ /[A-Za-z0-9_]/ }
function rawstart(s, i,   p, pp) {
  p = (i > 1) ? substr(s, i - 1, 1) : ""
  if (p == "" || !ident(p)) return 1
  if (p != "b") return 0
  pp = (i > 2) ? substr(s, i - 2, 1) : ""
  return pp == "" || !ident(pp)
}
function lex(s,   out, i, n, c, j, h) {
  out = ""; n = length(s); i = 1
  while (i <= n) {
    if (st == "block") {
      if (!match(substr(s, i), /\/\*|\*\//)) { i = n + 1; continue }
      i += RSTART - 1
      if (substr(s, i, 2) == "/*") bd++; else bd--
      i += 2
      if (bd == 0) st = "code"
      continue
    }
    if (st == "str") {
      if (!match(substr(s, i), /[\\"]/)) { i = n + 1; continue }
      i += RSTART - 1
      if (substr(s, i, 1) == "\\") { i += 2; continue }
      out = out DQ; i++; st = "code"; continue
    }
    if (st == "raw") {
      j = index(substr(s, i), DQ hashes)
      if (!j) { i = n + 1; continue }
      out = out DQ; i += j + length(hashes); st = "code"; continue
    }
    if (!match(substr(s, i), /[\/"r\047]/)) { out = out substr(s, i); break }
    out = out substr(s, i, RSTART - 1); i += RSTART - 1
    c = substr(s, i, 1)
    if (substr(s, i, 2) == "//") break
    if (substr(s, i, 2) == "/*") { st = "block"; bd = 1; i += 2; continue }
    if (c == DQ) { out = out DQ; st = "str"; i++; continue }
    if (c == "r") {
      h = ""; j = i + 1
      while (substr(s, j, 1) == "#") { h = h "#"; j++ }
      if (substr(s, j, 1) == DQ && rawstart(s, i)) { out = out DQ; hashes = h; st = "raw"; i = j + 1; continue }
      out = out c; i++; continue
    }
    if (c == Q) {
      if (substr(s, i + 1, 1) == "\\") {
        j = index(substr(s, i + 3), Q)
        if (j) { out = out Q Q; i += 3 + j; continue }
      } else if (substr(s, i + 2, 1) == Q) { out = out Q Q; i += 3; continue }
    }
    out = out c; i++
  }
  return out
}
# kw(S, from, re) — the offset of the next match of re in S at or after from that starts a word, or 0.
function kw(S, from, re,   p) {
  while (match(substr(S, from), re)) {
    p = from + RSTART - 1
    if (p == 1 || !ident(substr(S, p - 1, 1))) return p
    from = p + 1
  }
  return 0
}
function lineat(S, p,   t) { t = substr(S, 1, p - 1); return gsub(/\n/, "", t) + 1 }
function norm(t) {
  gsub(/[ \t\n]+/, " ", t); gsub(/ ?:: ?/, "::", t); gsub(/ ?[{] ?/, "{", t); gsub(/ ?[}] ?/, "}", t)
  gsub(/ ?, ?/, ",", t); sub(/^ /, "", t); sub(/ $/, "", t)
  return t
}
# expand(prefix, t) and tree(prefix, t) flatten a use tree into one path per leaf, in LV[1..NLV].
function expand(prefix, t,   d, i, c, start, n) {
  d = 0; start = 1; n = length(t)
  for (i = 1; i <= n + 1; i++) {
    c = (i <= n) ? substr(t, i, 1) : ","
    if (c == "{") d++
    else if (c == "}") d--
    else if (c == "," && d == 0) { if (i > start) tree(prefix, substr(t, start, i - start)); start = i + 1 }
  }
}
function tree(prefix, t,   b, e) {
  b = index(t, "{")
  if (!b) { LV[++NLV] = prefix t; return }
  e = length(t); while (e > b && substr(t, e, 1) != "}") e--
  expand(prefix substr(t, 1, b - 1), substr(t, b + 1, e - b - 1))
}
function root(p) {
  sub(/^&+ ?/, "", p); sub(/^::/, "", p); sub(/^self::/, "", p)
  return match(p, /^[A-Za-z0-9_]+/) ? substr(p, 1, RLENGTH) : ""
}
function named(r) { return r != "" && ((r in crate) || (r in alias)) }
function bound(p,   k, seg) {
  if (match(p, / as [A-Za-z0-9_]+$/)) return substr(p, RSTART + 4)
  k = split(p, seg, "::")
  if (seg[k] == "self" && k > 1) return seg[k - 1]
  return seg[k]
}
function body(S, p,   e) { e = index(substr(S, p), ";"); return e ? substr(S, p, e - 1) : substr(S, p) }
function report(S, p, form, name) { printf "%s\t%d\t%s\t%s\n", file, lineat(S, p), form, name }
function scan(   S, i, p, q, nu, U, k, grew, b, form, rhs, d, c, n, r) {
  S = ""; for (i = 1; i <= nl; i++) S = S L[i] "\n"
  split("", alias); nu = 0
  p = 1
  while ((q = kw(S, p, "use[ \t\n{:]"))) { NLV = 0; expand("", norm(body(S, q + 3))); for (k = 1; k <= NLV; k++) U[++nu] = LV[k]; p = q + 3 }
  p = 1
  while ((q = kw(S, p, "extern[ \t\n]+crate[ \t\n]"))) { b = norm(body(S, q)); sub(/^extern crate /, "", b); U[++nu] = b; p = q + 6 }
  do {
    grew = 0
    for (k = 1; k <= nu; k++) {
      r = root(U[k]); b = bound(U[k])
      if (named(r) && b != "" && b != "*" && b != "_" && b != "self" && b != "crate" && b != "super" && !(b in alias) && !(b in crate)) { alias[b] = 1; grew = 1 }
    }
  } while (grew)
  p = 1
  while ((q = kw(S, p, "pub[ \t\n]+(use|type|const|static|extern[ \t\n]+crate)[^A-Za-z0-9_]"))) {
    b = norm(body(S, q)); sub(/^pub /, "", b); p = q + 3
    if (b ~ /^use[ {:]/) {
      form = "pub use"; b = substr(b, 4); sub(/^ /, "", b); NLV = 0; expand("", b)
      for (k = 1; k <= NLV; k++) if (named(root(LV[k]))) { report(S, q, form, root(LV[k])); break }
      continue
    }
    if (b ~ /^extern crate /) { sub(/^extern crate /, "", b); if (named(root(b))) report(S, q, "pub extern crate", root(b)); continue }
    if (b ~ /^const (fn|unsafe|extern|async)[ (]/) continue
    match(b, /^[a-z]+/); form = "pub " substr(b, 1, RLENGTH)
    d = 0; n = length(b); rhs = ""
    for (i = 1; i <= n; i++) {
      c = substr(b, i, 1)
      if (c == "<") d++
      else if (c == ">" && substr(b, i - 1, 1) != "-") d--
      else if (c == "=" && d == 0) { rhs = substr(b, i + 1); break }
    }
    sub(/^ /, "", rhs)
    if (named(root(rhs))) report(S, q, form, root(rhs))
  }
}
BEGIN {
  Q = sprintf("%c", 39); DQ = "\""
  n = split(names, tmp, " "); for (i = 1; i <= n; i++) crate[tmp[i]] = 1
}
FNR == 1 { if (file != "") scan(); file = FILENAME; nl = 0; st = "code"; bd = 0; hashes = "" }
{ L[++nl] = lex($0) }
END { if (file != "") scan() }
'

# check_crate_reexports <metadata json> — no crate's src/ re-exports another workspace crate's items,
# in any of the forms the scanner above reads: by the other crate's library name, by the name the
# crate's Cargo.toml gives that dependency, or by a local alias of either made in the same file. Only
# files that name another crate are read, because an alias needs a `use` of the crate in that file.
check_crate_reexports() {
  local metadata=$1 rows dir names regex files hits status file line form name
  local -a list
  rows=$(jq -r '
    (.packages | map({key: (.manifest_path | sub("/Cargo.toml$"; "")), value: .name}) | from_entries) as $dirs
    | [.packages[] | {name, lib: ([.targets[] | select(.kind | index("lib")) | .name][0] // "")}] as $libs
    | .packages[] | .name as $own
    | [(.manifest_path | sub("/Cargo.toml$"; "")),
       ([($libs[] | select(.name != $own and .lib != "") | .lib),
         (.dependencies[] | select(.path != null and ($dirs[.path] != null) and .rename != null) | .rename | gsub("-"; "_"))]
        | unique | join(" "))] | @tsv' <<< "$metadata") \
    || { could_not_run "could not read the workspace crates from cargo metadata with jq — the crate re-export check did not run"; return; }
  [[ -n $rows ]] || { could_not_run "cargo metadata lists no workspace package — the crate re-export check did not run"; return; }
  while IFS=$'\t' read -r dir names; do
    [[ -n $names && -d $dir/src ]] || continue
    regex="\\b(${names// /|})\\b"
    status=0; files=$(grep -rlE --include='*.rs' -e "$regex" "$dir/src") || status=$?
    (( status == 1 )) && continue
    (( status == 0 )) || { could_not_run "could not search ${dir#"$CTL_ROOT/"}/src for re-exports"; continue; }
    mapfile -t list <<< "$files"
    hits=$(awk -v names="$names" "$CRATE_REEXPORT_AWK" "${list[@]}") \
      || { could_not_run "could not scan ${dir#"$CTL_ROOT/"}/src for re-exports with awk"; continue; }
    while IFS=$'\t' read -r file line form name; do
      [[ -n $file ]] || continue
      fail "${file#"$CTL_ROOT/"}:$line: $form of $name — a crate never re-exports another crate's items; import from the owning crate where it is used"
    done <<< "$hits"
  done <<< "$rows"
}
