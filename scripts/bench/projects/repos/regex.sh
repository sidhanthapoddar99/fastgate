# repos/regex.sh — rust-lang/regex, its four library crates tested on wasm32-wasip1 under wasmtime.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=regex
URL=https://github.com/rust-lang/regex.git
COMMIT=fde4946d4a3cb367338a21493ec91ec7106a12b4
LANGUAGE="Rust on WebAssembly"
TOOLS=(cargo-wasm fastgate)
LEAF=regex-lite/src/lib.rs          # regex-lite is standalone: no other crate depends on it
SHARED=regex-syntax/src/lib.rs      # the parser that regex-automata and regex are built on
COMMENT='//'
CODE_EDIT='#[doc(hidden)] pub const FASTGATE_BENCH: &str = "{note}";'   # the crate denies an item without docs
# regex-cli and regex-capi are left out: the CLI needs processes and files, and capi is a C library.
PACKAGES=(-p regex -p regex-syntax -p regex-automata -p regex-lite)
# wasm32-wasip1 has no threads: these tests spawn them, and the abort ends their whole test binary.
NO_THREADS=util::pool::tests::thread_owner   # a prefix: the four thread_owner tests

# regex does not commit Cargo.lock (its .gitignore lists it), so the benchmark ships the lockfile
# generated once during prep, which pins every dependency for every run.
put_lockfile() { cp "$CONFIGS/regex.Cargo.lock" "$1/Cargo.lock"; }

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  rustup target add wasm32-wasip1 > /dev/null
  [[ -x $HOME/.wasmtime/bin/wasmtime ]] || curl -sSf https://wasmtime.dev/install.sh | bash > /dev/null
  put_lockfile "$1"
  cargo fetch --locked
  install_config "$1" regex
}

tool_env() {            # $1 = tool, $2 = cache home
  export PATH="$HOME/.wasmtime/bin:$PATH" CARGO_TARGET_WASM32_WASIP1_RUNNER=wasmtime CARGO_BUILD_JOBS=8
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  rm -rf "$2/target" "${3:?}"/*
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    cargo-wasm) cargo test --target wasm32-wasip1 --locked --no-fail-fast "${PACKAGES[@]}" -- --skip "$NO_THREADS" ;;
    fastgate*) fastgate_run "$1" ;;
    *)         no_tool "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree, $2 = tool
  put_lockfile "$1"
  install_config "$1" regex
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$2/target" "$3"
}
