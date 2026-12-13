# repos/ruff.sh — astral-sh/ruff, a large Rust workspace.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=ruff
URL=https://github.com/astral-sh/ruff.git
COMMIT=b117d96a984357f7e7560e8672c4a382e203f5da
LANGUAGE=Rust
TOOLS=(nextest fastgate cargo-test sccache)
LEAF=crates/ruff_python_trivia_integration_tests/tests/whitespace.rs   # a test-only crate that nothing depends on, with tests to run
SHARED=crates/ruff_text_size/src/lib.rs    # text ranges; nearly every crate depends on it
COMMENT='//'
CODE_EDIT='#[doc = "fastgate benchmark edit"] pub fn fastgate_benchmark_edit() -> &'"'"'static str { "{note}" }'
BREAKS=(folder-mdtest child-fixture)
BREAK_FILE[folder-mdtest]=crates/ruff_linter/resources/mdtest/typing.md  # the tests of ruff_mdtest read it
BREAK_FIND[folder-mdtest]='form = TF("Path")'
BREAK_LINE[folder-mdtest]='form = TF("int")  # {note}'                   # the import of Path is unused now
BREAK_CASE[folder-mdtest]=typing
BREAK_FILE[child-fixture]=crates/ruff/resources/test/fixtures/unformatted.py     # a started ruff formats it
BREAK_LINE[child-fixture]='fastgate_bench  =  "{note}"'
BREAK_CASE[child-fixture]=format

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  cargo fetch --locked
  [[ $2 != sccache ]] || command -v sccache >/dev/null || mise use -g sccache@latest
  install_config "$1" "$(config_name ruff "$2")"
}

tool_env() {            # $1 = tool, $2 = cache home
  export INSTA_UPDATE=no MDTEST_UPDATE_SNAPSHOTS=0 CARGO_BUILD_JOBS=8
  unset RUSTC_WRAPPER SCCACHE_DIR
  case $1 in
    sccache)  export RUSTC_WRAPPER=sccache SCCACHE_DIR="$2/sccache" ;;
    fastgate*) fastgate_env "$2" ;;
  esac
  return 0
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  [[ $1 == sccache ]] && { sccache --stop-server >/dev/null 2>&1 || true; }   # no server running is fine
  rm -rf "$2/target" "${3:?}"/*
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    nextest|sccache) cargo nextest run --workspace --locked --build-jobs 8 --test-threads 8 --no-fail-fast ;;
    cargo-test)      cargo test --workspace --locked -j 8 --no-fail-fast -- --test-threads 8 ;;
    fastgate*) fastgate_run "$1" ;;
    *)         no_tool "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree, $2 = tool
  install_config "$1" "$(config_name ruff "$2")"
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$2/target" "$3"
}
