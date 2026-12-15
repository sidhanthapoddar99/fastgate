# repos/mbedtls.sh — Mbed-TLS/mbedtls, a C library with about 130 CTest programs.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=mbedtls
URL=https://github.com/Mbed-TLS/mbedtls.git
COMMIT=82e69999f91126589a28b70dd75b69fbcabe2711   # v3.6.8; a release holds the generated files
LANGUAGE=C
TOOLS=(ctest fastgate ccache)
LEAF=tests/suites/test_suite_base64.function   # only test_suite_base64 is made from it
SHARED=include/mbedtls/build_info.h            # every file includes it
DOCS=docs/architecture/testing/test-framework.md   # a page that no build and no test reads
COMMENT='//'
# `used` keeps the text in every object, and so in every test program; an unused constant would leave them
# as they were. A header is read more than once in one compile, so there the line guards itself. A .function
# file is read by a generator, which copies only what stands in a marked block.
SHARED_CODE_EDIT='#ifndef FASTGATE_BENCH
#define FASTGATE_BENCH
static const char fastgate_bench[] __attribute__((used)) = "{note}";
#endif'
LEAF_CODE_EDIT='/* BEGIN_HEADER */
static const char fastgate_bench[] __attribute__((used)) = "{note}";
/* END_HEADER */'
BREAKS=(library-base64 header-version submodule-certificate)
BREAK_FILE[library-base64]=library/base64.c    # every program that links base64.o stops at its start
BREAK_LINE[library-base64]='__attribute__((constructor)) static void fastgate_bench_break(void) { __builtin_trap(); } /* {note} */'
BREAK_CASE[library-base64]=base64
BREAK_FILE[header-version]=include/mbedtls/build_info.h    # one test compares this text with the release's
BREAK_FIND[header-version]='"3.6.8"'
BREAK_LINE[header-version]='"0.0.0"'
BREAK_CASE[header-version]=version
BREAK_FILE[submodule-certificate]=framework/data_files/test-ca.crt   # read by path; Git lists no file of a submodule
BREAK_FIND[submodule-certificate]='-----BEGIN CERTIFICATE-----'
BREAK_LINE[submodule-certificate]='{note}'
BREAK_CASE[submodule-certificate]=x509

# framework/ is a Git submodule. A new worktree has an empty one, so it is filled from the first
# checkout's copy, without the network.
submodule() {           # $1 = checkout
  local source="${FG_LAB:-$HOME/fastgate-lab}/src/mbedtls"
  local first=$source/framework
  [[ -e $first/.git ]] || git -C "$source" submodule update --init --quiet
  git -C "$1" -c protocol.file.allow=always -c submodule.framework.url="$first" submodule update --init --quiet
}

configure() {           # $1 = checkout, $2 = tool. Untimed: CMake writes the build files.
  local launcher=()
  [[ $2 == ccache ]] && launcher=(-DCMAKE_C_COMPILER_LAUNCHER=ccache)
  is_fastgate "$2" || cmake -S "$1" -B "$1/build" -DCMAKE_BUILD_TYPE=Release "${launcher[@]}" > /dev/null
}

repo_setup() {          # $1 = checkout, $2 = tool
  submodule "$1"
  configure "$1" "$2"
  install_config "$1" "$(config_name mbedtls "$2")"
}

tool_env() {            # $1 = tool, $2 = cache home
  unset CCACHE_DIR CCACHE_BASEDIR CCACHE_MAXSIZE
  [[ $1 == ccache ]] && export CCACHE_DIR="$2/ccache" CCACHE_BASEDIR="${FG_LAB:-$HOME/fastgate-lab}" CCACHE_MAXSIZE=20G
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  rm -rf "$2/build" "${3:?}"/*
  configure "$2" "$1"
}

# Five programs keep their keys in files of one name in build/tests, so they fail beside each other, and the
# project does not tell CTest. By hand they run one after another once the rest is done.
KEEP_APART='^psa_(its|crypto_slot_management|crypto_storage_format)'
ctests() {
  ctest --test-dir build -j8 -E "$KEEP_APART" || return
  ctest --test-dir build -j1 -R "$KEEP_APART"
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    ctest|ccache) phase build cmake --build build -j8 && phase test ctests ;;
    fastgate*)    fastgate_run "$1" ;;
    *)            no_tool "$1" ;;
  esac
}

worktree_setup() { repo_setup "$1" "$2"; }

disk_paths() { printf '%s\n' "$2/build" "$3"; }
