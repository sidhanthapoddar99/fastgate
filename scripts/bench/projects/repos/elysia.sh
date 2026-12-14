# repos/elysia.sh — elysiajs/elysia, a TypeScript library tested with bun test.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=elysia
URL=https://github.com/elysiajs/elysia.git
COMMIT=e212071ad4197cadcb9d95027ba8b9d1dea9dd20   # 1.4.32
LANGUAGE=Bun
TOOLS=(bun fastgate)
LEAF=test/sucrose/find-alias.test.ts       # a test file; most tests import the whole src/, so no source file is a leaf
SHARED=src/utils.ts
COMMENT='//'
CODE_EDIT="export const fastgateBench = '{note}'"
BREAKS=(library-formats)
# The type system loads this table of checks, and no test file names it. The line replaces one of them by a
# check that no address passes, so tests fail one by one, where an error at import would only stop whole files.
BREAK_FILE[library-formats]=src/type-system/format.ts
BREAK_LINE[library-formats]=";FormatRegistry.Set('email', (value) => value === '{note}')"

repo_setup() {          # $1 = checkout, $2 = tool; CI builds before it tests
  cd "$1" || return
  bun install --frozen-lockfile
  bun run build
  install_config "$1" "$(config_name elysia "$2")"
}

tool_env() {            # $1 = tool, $2 = cache home
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

make_cold() { rm -rf "${3:?}"/*; }          # bun test keeps no result cache

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    bun)        bun test ./test ;;
    fastgate*)  fastgate_run "$1" ;;
    *)          no_tool "$1" ;;
  esac
}

worktree_setup() { repo_setup "$1" "$2"; }

disk_paths() { printf '%s\n' "$3"; }
