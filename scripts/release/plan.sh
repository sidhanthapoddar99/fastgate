#!/usr/bin/env bash
# release/plan.sh — what a release workflow's run builds, and whether it publishes.
#
#   bash scripts/release/plan.sh <part> <kind> [<name>]
#
# <kind> and <name> are published.sh's: npm, crate, pypi or image with the registry's name for the part,
# or github-release for a part whose GitHub Release is the publish (files, desktop), with owner/repo,
# which defaults to GITHUB_REPOSITORY. It prints key=value lines for $GITHUB_OUTPUT:
#
#   sha       the commit to build: the commit the version's tag names when the tag exists (a tag: part,
#             or a version released before), else HEAD, so a version's files come from one commit
#   version   the part's version, as versions.sh --current reads it
#   tag       the version's tag name
#   state     new          publish it
#             published    the registry has it; the release job finishes the tag and the GitHub Release
#             superseded   a higher version of the part is tagged already, so this one is never
#                          published: a release never goes back, and npm refuses to
#
# Every job that publishes runs it again before it publishes, because "Re-run failed jobs" keeps the
# plan job's old answer, and a run re-run hours later must act on what is true then. It writes nothing.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
die() { printf 'plan: %s\n' "$*" >&2; exit 1; }
(( $# >= 2 && $# <= 3 )) || die "usage: plan.sh <part> <npm|crate|pypi|image|github-release> [<name>]"
part=$1 kind=$2 name=${3:-}

version=$(bash "$here/versions.sh" --current "$part")
tag=$(bash "$here/versions.sh" --tag "$part")
newest=$(bash "$here/versions.sh" --newest "$part")
sha=$(git rev-parse HEAD)
if tagged=$(git rev-parse -q --verify "refs/tags/$tag^{commit}"); then sha=$tagged; fi

if [[ -n $newest && $newest != "$version" && $(printf '%s\n' "$version" "$newest" | sort -V | tail -1) == "$newest" ]]; then
  state=superseded
else
  case $kind in
    github-release) state=$(bash "$here/published.sh" github-release "${name:-${GITHUB_REPOSITORY:?set GITHUB_REPOSITORY or name owner/repo}}" "$tag") ;;
    npm|crate|pypi|image) [[ -n $name ]] || die "$kind needs the part's name in the registry"
      state=$(bash "$here/published.sh" "$kind" "$name" "$version") ;;
    *) die "unknown kind $kind; one of: npm crate pypi image github-release" ;;
  esac
fi

printf 'sha=%s\nversion=%s\ntag=%s\nstate=%s\n' "$sha" "$version" "$tag" "$state"
case $state in
  superseded) printf 'plan: %s %s is superseded: %s is tagged already, so this version is skipped\n' "$part" "$version" "$newest" >&2 ;;
  *) printf 'plan: %s %s (%s) is %s; build from %s\n' "$part" "$version" "$tag" "$state" "${sha:0:12}" >&2 ;;
esac
