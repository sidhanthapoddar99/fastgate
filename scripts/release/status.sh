#!/usr/bin/env bash
# release/status.sh — `ctl release status`: for each release workflow in .github/workflows/, the part's
# version in this checkout, its tag, whether the registry has that version, and whether its GitHub
# Release exists. It reads and asks; it never publishes, tags or pushes. Publishing is the release
# workflows' job on GitHub, after the gate passes there (the project-release skill).
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
source "$here/_workflows.sh"

usage() { print_help "release status" "each released part: its version here, its tag, and what is published" \
  'release status [-h]' \
"For each .github/workflows/release-*.yml it prints one line:
  <part>  <kind>  <version>  <tag>  registry: published | new | unknown (why)  release: yes | no | unknown

  version    the part's version in this checkout (scripts/release/versions.sh --current)
  registry   whether npm, crates.io, PyPI or the image registry has that version
  release    whether the GitHub Release of the tag exists

A version that is new on both is what the next push of the default branch releases, once the
gate passes in CI. A private registry or repository needs its token in the environment:
NPM_TOKEN, REGISTRY_USER and REGISTRY_PASSWORD, GH_TOKEN (else gh auth token, when gh is installed)." \
"It asks the registries over the network and changes nothing."; }

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  "") ;;
  *) die "unknown argument $1; run ctl release status -h" ;;
esac
require_tools git curl jq

mapfile -t files < <(release_workflows)
if (( ${#files[@]} == 0 )); then
  say "no release workflows in .github/workflows/ — the project-release skill adds one per released part"
  exit 0
fi

repo=$(github_repository || true)
if [[ -z ${GH_TOKEN:-${GITHUB_TOKEN:-}} ]] && command -v gh >/dev/null 2>&1; then
  GH_TOKEN=$(gh auth token 2>/dev/null || true); export GH_TOKEN
fi

# ask <published.sh args…> — the verdict, or `unknown (<the script's reason>)`.
ask() {
  local out
  if out=$(bash "$here/published.sh" "$@" 2>&1); then echo "$out"
  else echo "unknown ($(sed 's/^[^[:alnum:]]* //' <<<"$out" | tail -1))"; fi
}

step "releases from .github/workflows/"
for f in "${files[@]}"; do
  part=$(workflow_env "$f" PART) kind=$(workflow_env "$f" RELEASE)
  if [[ -z $part || $part == *'<'* ]]; then warn "$f: PART is not filled in"; continue; fi
  if ! version=$(bash "$here/versions.sh" --current "$part" 2>&1); then warn "$f: $part — ${version##*✗ }"; continue; fi
  tag=$(bash "$here/versions.sh" --tag "$part")
  if name=$(workflow_registry_name "$f"); then
    case $kind in
      npm) registry=$(NPM_REGISTRY=$(workflow_env "$f" NPM_REGISTRY) ask npm "$name" "$version") ;;
      files|desktop) registry="the GitHub Release" ;;
      *) registry=$(ask "$kind" "$name" "$version") ;;
    esac
  else registry="unknown ($name)"; fi
  if [[ -n $repo ]]; then release=$(ask github-release "$repo" "$tag"); else release="unknown (no GitHub origin remote)"; fi
  case $release in published) release=yes ;; new) release=no ;; esac
  say "  $part  $kind  $version  $tag  registry: $registry  release: $release"
done
