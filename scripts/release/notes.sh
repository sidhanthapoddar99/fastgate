#!/usr/bin/env bash
# release/notes.sh — print the changelog section of one version, the text of its GitHub Release.
#
#   bash scripts/release/notes.sh <version> [<changelog>]
#
# The changelog defaults to CHANGELOG.md. The section starts at a heading that names the version, as
# `## 1.4.0`, `## v1.4.0`, `## [1.4.0] - 2026-11-28` or `### 1.4.0 — title`, and ends before the next
# heading of the same or a higher level. A heading such as `## 1.4.0-rc.1` names another version. It
# prints nothing and exits 0 when the file or the section is missing, so the caller falls back to the
# notes GitHub writes from the commits.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"

(( $# >= 1 && $# <= 2 )) || die "usage: notes.sh <version> [<changelog>]"
version=$1 file=${2:-CHANGELOG.md}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]] || die "'$version' is not a version such as 1.4.0"
[[ -f $file ]] || exit 0

awk -v version="$version" '
  function level(line) { match(line, /^#+/); return RLENGTH }
  /^#+[[:space:]]/ {
    if (inside && level($0) <= depth) exit
    if (!inside) {
      title = $0; sub(/^#+[[:space:]]+/, "", title); sub(/^\[/, "", title); sub(/^v/, "", title)
      if (index(title, version) == 1) {
        rest = substr(title, length(version) + 1)
        if (rest == "" || rest ~ /^[]):[:space:]]/) { inside = 1; depth = level($0); next }
      }
    }
  }
  inside { lines[++n] = $0 }
  END {
    while (n > 0 && lines[n] ~ /^[[:space:]]*$/) n--          # no trailing blank lines
    for (i = 1; i <= n && lines[i] ~ /^[[:space:]]*$/; i++) {} # no leading blank lines
    for (; i <= n; i++) print lines[i]
  }' "$file"
