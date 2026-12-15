#!/usr/bin/env bash
# release/github-release.sh — create a part's git tag and its GitHub Release, once. Every release
# workflow ends with it after its publish step, so a tag exists only for a version that was published
# (the project-release skill).
#
#   bash scripts/release/github-release.sh <part> [--changelog <file>] [--notes-add <file>] [--not-latest] [<file to attach>…]
#
# The tag is `versions.sh --tag <part>`, on the commit RELEASE_SHA names. The new-release path
# also runs the full uncached gate on that exact checkout. The text is the version's
# section of the changelog (notes.sh), or the notes GitHub writes from the commits when it has none;
# --notes-add puts a file's text before either, such as which systems the release covers.
# A release that already exists is left as it is, and its files are not looked for, so a rerun
# changes nothing. --not-latest keeps the repository's "Latest" badge where it is, for a part that is
# not the main product, and a version lower than one the part has tagged already never takes it, so
# a late run of an older version leaves the badge on the newer one. In a repo with several parts the
# root changelog is not read without --changelog, because a section headed 1.4.0 may be another
# part's; GitHub writes the notes instead. Needs gh, GH_TOKEN with contents: write, GITHUB_REPOSITORY and RELEASE_SHA.
# RELEASE_SHA is its own name because GitHub sets GITHUB_SHA itself, over any value a step gives it,
# and under workflow_run that is the newest commit, not the one the gate passed. gh uploads the files to a draft and publishes it after, so the
# release suits a repository with immutable releases turned on.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/worktree/_git.sh"
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

part="" changelog="" add="" latest=1 files=()
while (( $# )); do case "$1" in
  --changelog) [[ -n ${2:-} ]] || die "--changelog needs a file"; changelog="$2"; shift ;;
  --notes-add) [[ -n ${2:-} ]] || die "--notes-add needs a file"; add="$2"; shift ;;
  --not-latest) latest=0 ;;
  -*) die "unknown flag $1" ;;
  *) if [[ -z $part ]]; then part="$1"; else files+=("$1"); fi ;;
esac; shift; done
[[ -n $part ]] || die "usage: github-release.sh <part> [--changelog <file>] [--notes-add <file>] [--not-latest] [<file>…]"
[[ -z $add || -f $add ]] || die "$add does not exist, so the notes would lack it"
for v in GITHUB_REPOSITORY RELEASE_SHA; do [[ -n ${!v:-} ]] || die "$v is not set; the workflow gives RELEASE_SHA the commit the gate passed"; done
[[ $RELEASE_SHA =~ ^[0-9a-f]{40}$ ]] || die "RELEASE_SHA is not a full commit: $RELEASE_SHA"
[[ -n ${GH_TOKEN:-} ]] || die "GH_TOKEN is not set; give the step GH_TOKEN: \${{ github.token }} and the job contents: write"
require_tools gh git

release_require_checkout() {
  local dirty
  [[ $(wt_commit "$CTL_ROOT" HEAD) == "$RELEASE_SHA" ]] || die "check out RELEASE_SHA before publishing"
  dirty=$(wt_dirty "$CTL_ROOT") || die "cannot verify the release checkout"
  [[ -z $dirty ]] || die "the release checkout has uncommitted changes"
}

release_fresh_gate() {
  release_require_checkout
  say "· full uncached gate before publishing"
  # The publishing process has credentials. Give the gate only its runtime settings.
  env -i "PATH=$PATH" "HOME=$HOME" "CI=${CI:-}" "XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-}" \
    "DBUS_SESSION_BUS_ADDRESS=${DBUS_SESSION_BUS_ADDRESS:-}" \
    WORKTREE_ONLY=0 ./ctl gate --all --rerun ||
    die "the uncached release gate failed; nothing published"
  release_require_checkout
}

version=$(bash "$here/versions.sh" --current "$part")
tag=$(bash "$here/versions.sh" --tag "$part")
newest=$(bash "$here/versions.sh" --newest "$part")
if [[ -n $newest && $newest != "$version" && $(printf '%s\n' "$version" "$newest" | sort -V | tail -1) == "$newest" ]]; then
  latest=0; warn "$part $newest is tagged already, so $version does not take the Latest badge"
fi
state=$(bash "$here/published.sh" github-release "$GITHUB_REPOSITORY" "$tag")
if [[ $state == published ]]; then ok "the release $tag already exists; nothing to do"; exit 0; fi
for f in ${files[@]+"${files[@]}"}; do [[ -f $f ]] || die "$f does not exist, so the release would ship without it"; done
release_fresh_gate

notes=$(mktemp); trap 'rm -f "$notes"' EXIT
if [[ -n $changelog ]] || (( $(bash "$here/versions.sh" --parts | wc -l) == 1 )); then
  bash "$here/notes.sh" "$version" ${changelog:+"$changelog"} > "$notes"
fi
args=(release create "$tag" --repo "$GITHUB_REPOSITORY" --target "$RELEASE_SHA" --title "$part $version")
if [[ -s $notes ]]; then
  if [[ -n $add ]]; then { cat "$add"; echo; cat "$notes"; } > "$notes.all"; mv "$notes.all" "$notes"; fi
  args+=(--notes-file "$notes")
else
  # gh puts the text of --notes before the notes it generates.
  args+=(--generate-notes ${add:+--notes "$(cat "$add")"})
fi
(( latest )) || args+=(--latest=false)
gh "${args[@]}" ${files[@]+"${files[@]}"} >/dev/null || die "gh could not create the release $tag"
ok "released $tag on $(cut -c1-12 <<<"$RELEASE_SHA")${files[*]:+ with ${#files[@]} files}"
