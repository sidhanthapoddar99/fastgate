// Keep the two local build caches isolated in their own Gradle user homes.
gradle.settingsEvaluated {
    buildCache.remote?.isEnabled = false
}
