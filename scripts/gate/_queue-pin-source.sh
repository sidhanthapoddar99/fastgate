#!/usr/bin/env bash
# Resolve the version from a commit that actually served as the local main tip.

fg_queue_landed_version() {
  local commit=$1 ref=refs/heads/main tip version
  tip=$(git rev-parse --verify "$ref^{commit}") ||
    fg_queue_unavailable "cannot resolve local main"
  if [[ $commit != "$tip" ]]; then
    git merge-base --is-ancestor "$commit" "$tip" &&
      git reflog show --format=%H "$ref" | grep -Fx -- "$commit" >/dev/null ||
      fg_queue_unavailable "$commit has no record as a landed tip of local main"
  fi
  version=$(
    git show "$commit:apps/fast-gate/Cargo.toml" |
      sed -n '/^\[workspace\.package\]$/,/^\[/s/^version = "\([^"]*\)"$/\1/p'
  ) || fg_queue_unavailable "cannot read the landed CLI version"
  [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
    fg_queue_unavailable "cannot read the landed CLI version"
  printf '%s\n' "$version"
}
