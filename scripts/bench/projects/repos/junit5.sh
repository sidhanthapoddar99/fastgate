# repos/junit5.sh — junit-team/junit-framework (JUnit 5/6), a Gradle multi-project Java build.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=junit5
URL=https://github.com/junit-team/junit-framework.git
COMMIT=17dffc23ff11f082b8b700cd5017a925df527be5
LANGUAGE=Java
TOOLS=(gradle gradle-rerun fastgate fastgate-nocache)
LEAF=jupiter-tests/src/test/java/org/junit/jupiter/api/AssertTrueAssertionsTests.java   # one test class
SHARED=junit-platform-commons/src/main/java/org/junit/platform/commons/util/Preconditions.java  # used by every module
COMMENT='//'

# `gradle` is the own command, which skips a test task Gradle finds UP-TO-DATE (its own cache);
# `gradle-rerun` adds --rerun, so every run executes the tests, as `fastgate-nocache` does.
# The repo ships gradle.properties with the build cache, configuration cache and parallel builds
# on, so the own command is plain `./gradlew test`: Gradle's local build cache is already in it.
# The remote build cache and Predictive Test Selection are switched off for both tools (repo_setup).
# platform-tooling-support-tests is skipped in both tools: its tests start Gradle and Maven builds
# whose daemons outlive the command, which fastgate fails as FG6027 (see the config).
# Gradle's daemon JVM is Java 25 (gradle/gradle-daemon-jvm.properties).

repo_setup() {
  install_config "$1" junit5
}

# Warm-up calls tool_env twice in the same shell. Resolve the JDK once,
# while mise can still see its own installation under the original HOME.
bench_jdk=''
tool_env() {            # $1 = tool, $2 = cache home
  if [[ -z $bench_jdk ]]; then
    mise install -q java@temurin-25 > /dev/null || return 1
    bench_jdk=$(mise where java@temurin-25) || return 1
    [[ -n $bench_jdk ]] || return 1
  fi
  export JAVA_HOME="$bench_jdk"
  if is_fastgate "$1"; then fastgate_env "$2" "$1" || return 1; fi
  export HOME="${2:?}/home" GRADLE_USER_HOME="$2/gradle-home"
  mkdir -p "$HOME" "$GRADLE_USER_HOME"
}

build_dirs() {          # $1 = checkout. Every Gradle build folder, but none inside a source tree.
  (cd "$1" && find . -name build -type d -not -path "*/src/*" -prune -printf "$1/%P\n")
}

make_cold() {           # Keep downloads in the tool's own Gradle home.
  tool_env "$1" "$3" || return 1
  (cd "$2" && ./gradlew --stop) || return 1
  rm -rf "$2/.gradle" "${3:?}/fastgate" "${GRADLE_USER_HOME:?}/caches/build-cache-1"
  build_dirs "$2" | xargs -r rm -rf
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  local options=(-I bench.init.gradle.kts -Pjunit.develocity.predictiveTestSelection.enabled=false)
  case $1 in
    gradle)       ./gradlew "${options[@]}" test -x :platform-tooling-support-tests:test --console=plain ;;
    gradle-rerun) ./gradlew "${options[@]}" test --rerun -x :platform-tooling-support-tests:test --console=plain ;;
    fastgate*) fastgate_run "$1" ;;
    *)         no_tool "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree, $2 = tool
  repo_setup "$1"
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  build_dirs "$2"
  printf '%s\n' "$2/.gradle" "$3"
}
