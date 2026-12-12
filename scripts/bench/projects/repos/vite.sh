# repos/vite.sh — vitejs/vite, a TypeScript monorepo; the unit suite only.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=vite
URL=https://github.com/vitejs/vite.git
COMMIT=1bec96efa7279f8730e8c210076f2b0db8a1d076
TOOLS=(vitest fastgate fastgate-nocache vitest-changed)
LEAF=packages/create-vite/src/index.ts     # the scaffolding CLI; no other package imports it
SHARED=packages/vite/src/node/utils.ts     # vite's node utilities, imported across the core
COMMENT='//'

# The unit tests import the built workspace packages, so every checkout installs and builds first.
repo_setup() {          # $1 = checkout
  cd "$1" || return
  pnpm install --frozen-lockfile && pnpm run build
  install_config "$1" vite vitest-retries.mjs   # fastgate's JUnit reporter with retry counts
}

tool_env() {            # $1 = tool, $2 = cache home
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

# Cold: drop Vite's and Vitest's generated caches; keep the install and the built packages.
make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  find "$2" -maxdepth 4 -path '*/node_modules/.vite*' -prune -exec rm -rf {} +
  rm -rf "${3:?}"/*
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    vitest)         pnpm run test-unit --maxWorkers=8 ;;
    # Vitest's own changed-only mode, on the uncommitted changes; a clean tree runs everything.
    vitest-changed) if tree_dirty; then pnpm run test-unit --maxWorkers=8 --changed HEAD
                    else pnpm run test-unit --maxWorkers=8; fi ;;
    fastgate|fastgate-nocache) fastgate_run "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree
  repo_setup "$1"
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  find "$2" -maxdepth 4 -path '*/node_modules/.vite*' -prune -print
  printf '%s\n' "$3"
}
