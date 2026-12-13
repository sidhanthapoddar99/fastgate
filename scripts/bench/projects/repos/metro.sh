# repos/metro.sh — facebook/metro, a JavaScript monorepo tested with Jest; no build step.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=metro
URL=https://github.com/facebook/metro.git
COMMIT=17ebf30922e43501d2a2d84a85798075be4a8a5a   # v0.88.2
LANGUAGE=JavaScript
TOOLS=(jest fastgate jest-changed)
LEAF=packages/buck-worker-tool/src/worker-tool.js  # a package no other package imports; one test file
SHARED=packages/metro-core/src/canonicalize.js     # imported by metro-core's index, which most packages load
COMMENT='//'
CODE_EDIT="const fastgateBench = '{note}';"
BREAKS=(name-transformer)
# Metro's default config names this package as text, and the transform worker loads it by that name.
BREAK_FILE[name-transformer]=packages/metro-babel-transformer/src/index.js
BREAK_LINE[name-transformer]='throw new Error("{note}");'

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  command -v yarn > /dev/null || { echo "metro: yarn is missing; _boot.sh installs it" >&2; return 1; }
  yarn install --frozen-lockfile --non-interactive
  install_config "$1" "$(config_name metro "$2")"
}

tool_env() {            # $1 = tool, $2 = cache home
  export JEST_CACHE="$2/jest"      # Jest's default is one folder in /tmp, which every tool would share
  is_fastgate "$1" && { unset JEST_CACHE; fastgate_env "$2"; }
  return 0
}

make_cold() { rm -rf "${3:?}"/*; }

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    jest)         yarn --silent jest --maxWorkers=8 --cacheDirectory="$JEST_CACHE" ;;
    # Jest's own changed-only mode, on the uncommitted changes; a clean tree runs everything.
    jest-changed) if tree_dirty; then yarn --silent jest --maxWorkers=8 --cacheDirectory="$JEST_CACHE" --onlyChanged
                  else yarn --silent jest --maxWorkers=8 --cacheDirectory="$JEST_CACHE"; fi ;;
    fastgate*)    fastgate_run "$1" ;;
    *)            no_tool "$1" ;;
  esac
}

worktree_setup() { repo_setup "$1" "$2"; }

disk_paths() { printf '%s\n' "$3"; }
