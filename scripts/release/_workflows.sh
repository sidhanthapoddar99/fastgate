# release/_workflows.sh — read the repo's release workflows. SOURCE this, do not execute it.
# shellcheck shell=bash
# `ctl release status` and `ctl check` read them here, so the two agree on what a workflow releases.
#
# A release workflow is .github/workflows/release-*.yml, copied from the project-release skill. Its
# top-level env says what it publishes, one `  KEY: value` line each:
#   PART      the part's name in VERSION_PARTS
#   RELEASE   npm · crate · pypi · image · files · desktop
#   and the name the registry knows: DIR (npm: the folder of package.json), NPM_REGISTRY, CRATE,
#   PROJECT, IMAGE. A files or desktop release needs none: its release is the GitHub Release.

RELEASE_KINDS="npm crate pypi image files desktop"

# release_workflows — each release workflow's path, one per line, sorted; nothing when there is none.
release_workflows() {
  local f
  for f in "$CTL_ROOT"/.github/workflows/release-*.yml; do [[ -f $f ]] && printf '%s\n' "${f#"$CTL_ROOT"/}"; done
  return 0
}

# workflow_env <file> <KEY> — the value of the top-level env key, without its comment; empty when absent.
workflow_env() {
  awk -v key="$2" '
    /^env:[[:space:]]*$/ { inside = 1; next }
    /^[^[:space:]#]/ { inside = 0 }
    inside && $0 ~ "^  " key ":" {
      v = $0; sub("^  " key ":[[:space:]]*", "", v); sub(/[[:space:]]+#.*$/, "", v); gsub(/^["\047]|["\047]$/, "", v)
      print v; exit }' "$CTL_ROOT/$1"
}

# workflow_registry_name <file> — the name the release's registry knows, from the workflow: the npm
# package name read from DIR/package.json, CRATE, PROJECT, IMAGE, or owner/name for a files release
# (from GITHUB_REPOSITORY or the origin remote). Returns 1, naming why, when it cannot tell.
workflow_registry_name() {
  local f=$1 kind dir
  kind=$(workflow_env "$f" RELEASE)
  case $kind in
    npm) dir=$(workflow_env "$f" DIR)
         [[ -f $CTL_ROOT/$dir/package.json ]] || { echo "no package.json in DIR ($dir)"; return 1; }
         jq -er .name "$CTL_ROOT/$dir/package.json" 2>/dev/null || { echo "$dir/package.json has no name"; return 1; } ;;
    crate) workflow_env "$f" CRATE ;;
    pypi) workflow_env "$f" PROJECT ;;
    image) workflow_env "$f" IMAGE ;;
    files|desktop) github_repository || { echo "no GitHub origin remote"; return 1; } ;;
    *) echo "RELEASE is '${kind}', not one of: $RELEASE_KINDS"; return 1 ;;
  esac
}

# github_repository — owner/name of this repo on GitHub: GITHUB_REPOSITORY, else the origin remote.
github_repository() {
  local url
  [[ -n ${GITHUB_REPOSITORY:-} ]] && { echo "$GITHUB_REPOSITORY"; return 0; }
  url=$(git -C "$CTL_ROOT" remote get-url origin 2>/dev/null) || return 1
  [[ $url =~ github\.com[:/]([^/]+)/([^/]+)$ ]] || return 1
  echo "${BASH_REMATCH[1]}/${BASH_REMATCH[2]%.git}"
}
