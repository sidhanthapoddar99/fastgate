// Gradle init script for the benchmark, installed in ~/.gradle/init.d by repos/junit5.sh.
// 1. Turn off the remote build cache. junit's settings read compiled outputs and test results from
//    develocity.junit.org anonymously, so a "cold" build was mostly downloads (100 tasks FROM-CACHE).
// 2. Put the local build cache in the folder FG_GRADLE_BUILD_CACHE names, so each tool keeps its own
//    build cache and make_cold clears one tool's cache, not the downloads the tools share in ~/.gradle.
gradle.settingsEvaluated {
    buildCache.remote?.isEnabled = false
    val dir = System.getenv("FG_GRADLE_BUILD_CACHE")
    if (dir != null) {
        buildCache {
            local {
                directory = java.io.File(dir)
            }
        }
    }
}
