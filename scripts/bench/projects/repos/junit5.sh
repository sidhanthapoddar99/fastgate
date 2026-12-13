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

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  mise install -q java@temurin-25 > /dev/null   # Gradle and the build toolchain both want Java 25
  mkdir -p "$HOME/.gradle/init.d"
  cp "$CONFIGS/junit5-cache.init.gradle.kts" "$HOME/.gradle/init.d/fastgate-bench-cache.init.gradle.kts"
  # Predictive Test Selection asks develocity.junit.org which test classes to run and skipped most
  # of them (9 of 168 classes ran in one project), so neither tool would run the whole suite.
  grep -qx 'junit.develocity.predictiveTestSelection.enabled=false' "$HOME/.gradle/gradle.properties" 2>/dev/null \
    || echo 'junit.develocity.predictiveTestSelection.enabled=false' >> "$HOME/.gradle/gradle.properties"
  install_config "$1" junit5
}

tool_env() {            # $1 = tool, $2 = cache home
  mise install -q java@temurin-25 > /dev/null   # tool_env runs before repo_setup, so install here too
  export JAVA_HOME; JAVA_HOME="$(mise where java@temurin-25)"
  export FG_GRADLE_BUILD_CACHE="$2/gradle-build-cache"
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

build_dirs() {          # $1 = checkout. Every Gradle build folder, but none inside a source tree.
  (cd "$1" && find . -name build -type d -not -path "*/src/*" -prune -printf "$1/%P\n")
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home. Keeps ~/.gradle's downloads.
  (cd "$2" && ./gradlew --stop) > /dev/null 2>&1 || true
  rm -rf "$2/.gradle" "${3:?}"/*
  # fastgate's reuse-eligible targets start without FG_GRADLE_BUILD_CACHE, so their Gradle uses the
  # default local build cache; only the fastgate tools use it, so their cold run clears it.
  if is_fastgate "$1"; then rm -rf "$HOME/.gradle/caches/build-cache-1"; fi
  build_dirs "$2" | xargs -r rm -rf
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    gradle)       ./gradlew test -x :platform-tooling-support-tests:test --console=plain ;;
    gradle-rerun) ./gradlew test --rerun -x :platform-tooling-support-tests:test --console=plain ;;
    fastgate*) fastgate_run "$1" ;;
    *)         no_tool "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree, $2 = tool
  install_config "$1" junit5
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  build_dirs "$2"
  printf '%s\n' "$2/.gradle" "$3"
}
