# repos/abseil-cpp.sh — abseil/abseil-cpp, a large C++ library built with CMake and tested with CTest.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=abseil-cpp
URL=https://github.com/abseil/abseil-cpp.git
COMMIT=4ea0d22c0d59e1fb069c8beec98c618fd3b03d89
TOOLS=(ctest fastgate fastgate-nocache ccache bazel)
LEAF=absl/strings/str_cat_test.cc   # a test source: nothing includes it, only absl_str_cat_test compiles it
SHARED=absl/base/config.h           # the configuration header nearly every abseil file includes
COMMENT='//'

# The project's own CI flags for CMake (ci/linux_gcc-latest_libstdcxx_cmake.sh), with googletest pinned
# to the version that CI pins, so configure never fetches a moving googletest.
CMAKE_FLAGS=(-DABSL_BUILD_TESTING=ON -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_STANDARD=17
  -DABSL_GOOGLETEST_DOWNLOAD_URL=https://github.com/google/googletest/releases/download/v1.18.0/googletest-1.18.0.tar.gz)
BAZEL_VERSION=9.1.0                  # the version abseil's Bazel CI pins (USE_BAZEL_VERSION)

configure() {           # $1 = checkout, $2 = tool. Untimed: CMake writes the build files.
  local launcher=()
  [[ $2 == ccache ]] && launcher=(-DCMAKE_CXX_COMPILER_LAUNCHER=ccache -DCMAKE_C_COMPILER_LAUNCHER=ccache)
  cmake -S "$1" -B "$1/build" "${CMAKE_FLAGS[@]}" "${launcher[@]}" > /dev/null
}

bazel_cmd() {           # Bazel with a per-tool output root, so make_cold can clear it, and shared downloads.
  USE_BAZEL_VERSION=$BAZEL_VERSION bazelisk --output_user_root="$BAZEL_ROOT" "$@"
}

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  install_config "$1" abseil-cpp
  case $2 in
    bazel) bazel_cmd fetch --repository_cache="$HOME/.cache/bazel-repo" //absl/... > /dev/null ;;
    *)     configure "$1" "$2" ;;
  esac
}

tool_env() {            # $1 = tool, $2 = cache home
  unset CCACHE_DIR BAZEL_ROOT
  case $1 in
    ccache)   export CCACHE_DIR="$2/ccache" CCACHE_BASEDIR="$HOME/fastgate-lab" CCACHE_MAXSIZE=20G ;;
    bazel)    export BAZEL_ROOT="$2/bazel" ;;
    fastgate|fastgate-nocache) fastgate_env "$2" ;;
  esac
  return 0
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  if [[ $1 == bazel ]]; then
    (cd "$2" && BAZEL_ROOT="$3/bazel" bazel_cmd shutdown) > /dev/null 2>&1 || true
    chmod -R u+w "$3/bazel" 2>/dev/null || true   # Bazel leaves read-only output folders
  fi
  rm -rf "$2/build" "${3:?}"/*
  [[ $1 == bazel ]] || configure "$2" "$1"
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  export TZDIR="$2/absl/time/internal/cctz/testdata/zoneinfo"   # as abseil's CI sets it
  case $1 in
    ctest|ccache) cmake --build build -j8 && ctest --test-dir build -j8 ;;
    fastgate|fastgate-nocache) fastgate_run "$1" ;;
    bazel)        bazel_cmd test //absl/... --repository_cache="$HOME/.cache/bazel-repo" \
                    --compilation_mode=opt --keep_going --test_output=errors \
                    --test_tag_filters=-benchmark --test_env=TZDIR="$TZDIR" --jobs=8 --local_test_jobs=8 ;;
  esac
}

worktree_setup() {      # $1 = a new worktree, $2 = tool
  install_config "$1" abseil-cpp
  [[ $2 == bazel ]] || configure "$1" "$2"
}

# fastgate's warm scenarios start from a tree CMake built outside the timer, because an early version's
# 4 GiB first-run memory cap (FG8024) stopped it from finishing abseil's first build.
before_warm() {         # $1 = tool, $2 = checkout
  is_fastgate "$1" || return 0
  cd "$2" && cmake --build build -j8 > /dev/null
}

# A Bazel worktree leaves its server running (about 0.7 GB each; eight of them once kept fastgate's
# next run waiting for memory), so it is shut down before the worktree goes.
worktree_cleanup() {    # $1 = the worktree
  local tool main
  tool=$(basename "$(dirname "$1")")
  if [[ $tool == bazel ]]; then
    (cd "$1" && BAZEL_ROOT="$HOME/fastgate-lab/home/abseil-cpp/bazel/bazel" bazel_cmd shutdown) > /dev/null 2>&1 || true
  fi
  main=$(git -C "$1" rev-parse --path-format=absolute --git-common-dir)
  git -C "${main%/.git}" worktree remove --force "$1"
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$2/build" "$3"
}
