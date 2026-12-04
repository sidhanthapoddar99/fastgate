#!/usr/bin/env bash
# Resolve the version from a commit that actually served as the local main tip.

fg_queue_source_app() {
  local commit=$1
  local OLD_PIN_APP=apps/fast-gate
  if git cat-file -e "$commit:apps/fastgate/Cargo.toml" 2>/dev/null; then
    printf '%s\n' apps/fastgate
  elif git cat-file -e "$commit:$OLD_PIN_APP/Cargo.toml" 2>/dev/null; then
    printf '%s\n' "$OLD_PIN_APP"
  else
    fg_queue_unavailable "cannot find the landed CLI workspace"
  fi
}

fg_queue_landed_version() {
  local commit=$1 ref=refs/heads/main tip app entry record version
  tip=$(git rev-parse --verify "$ref^{commit}") ||
    fg_queue_unavailable "cannot resolve local main"
  if [[ $commit != "$tip" ]]; then
    git merge-base --is-ancestor "$commit" "$tip" &&
      git reflog show --format=%H "$ref" | grep -Fx -- "$commit" >/dev/null ||
      fg_queue_unavailable "$commit has no record as a landed tip of local main"
  fi
  app=$(fg_queue_source_app "$commit") || return 3
  entry=$(git ls-tree "$commit" -- "$app/VERSION") ||
    fg_queue_unavailable "cannot inspect the landed CLI version"
  case "$entry" in
    "100644 blob "*)
      record=$(git cat-file blob "$commit:$app/VERSION" && printf '.') ||
        fg_queue_unavailable "cannot read the landed CLI version"
      version=${record%$'\n'.}
      ;;
    "")
      # Before the product version had a file of its own, it was a Cargo version.
      version=$(
        git show "$commit:$app/Cargo.toml" |
          sed -n '/^\[workspace\.package\]$/,/^\[/s/^version = "\([^"]*\)"$/\1/p'
      ) || fg_queue_unavailable "cannot read the landed CLI version"
      ;;
    *) fg_queue_unavailable "the landed CLI version is not a regular VERSION file" ;;
  esac
  [[ $version =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
    fg_queue_unavailable "cannot read the landed CLI version"
  printf '%s\n' "$version"
}
