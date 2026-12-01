//! Gradle chooses its configuration-cache controller before evaluating init scripts.

use super::super::identity;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

const KEYS: [&str; 2] = [
    "org.gradle.configuration-cache",
    "org.gradle.unsafe.configuration-cache",
];

pub(super) fn unset(
    argv: &[String],
    paths: &[PathBuf],
    env: &impl Fn(&str) -> Option<OsString>,
) -> io::Result<bool> {
    if argv.iter().any(|arg| arg.contains("configuration-cache")) || environment_has_override(env) {
        return Ok(false);
    }
    for path in paths {
        if identity::read(path)?.is_some_and(|text| text.lines().any(property)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn environment_has_override(env: &impl Fn(&str) -> Option<OsString>) -> bool {
    KEYS.iter()
        .any(|key| env(&format!("ORG_GRADLE_PROJECT_{key}")).is_some())
        || [
            "GRADLE_OPTS",
            "JAVA_OPTS",
            "JAVA_TOOL_OPTIONS",
            "JDK_JAVA_OPTIONS",
        ]
        .into_iter()
        .filter_map(env)
        .any(|value| KEYS.iter().any(|key| value.to_string_lossy().contains(key)))
}

pub(super) fn paths(
    cwd: &Path,
    gradle: &Path,
    env: &impl Fn(&str) -> Option<OsString>,
) -> Vec<PathBuf> {
    let root = cwd
        .ancestors()
        .find(|path| {
            path.join("settings.gradle").exists() || path.join("settings.gradle.kts").exists()
        })
        .unwrap_or(cwd);
    let user = user_home(cwd, env);
    let install = (gradle.file_name().is_some_and(|name| name == "gradle"))
        .then(|| gradle.parent()?.parent().map(Path::to_owned))
        .flatten();
    [
        Some(root.to_owned()),
        Some(cwd.to_owned()),
        user,
        install,
        env("GRADLE_HOME").map(|p| cwd.join(p)),
    ]
    .into_iter()
    .flatten()
    .map(|path| path.join("gradle.properties"))
    .collect()
}

pub(super) fn user_home(cwd: &Path, env: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    env("GRADLE_USER_HOME")
        .map(|home| cwd.join(home))
        .or_else(|| env("HOME").map(|home| cwd.join(home).join(".gradle")))
}

fn property(line: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with(['#', '!']) || line.is_empty() {
        return false;
    }
    // An escaped or continued key might spell an override. Preserve the user's setting.
    line.contains('\\')
        || line
            .split([':', '=', ' ', '\t', '\u{c}'])
            .next()
            .is_some_and(|key| KEYS.contains(&key))
}

#[cfg(test)]
mod tests {
    use super::property;

    #[test]
    fn preserves_disabled_and_escaped_settings() {
        assert!(property("  org.gradle.configuration-cache: false"));
        assert!(property("org.gradle.unsafe.configuration-cache = false"));
        assert!(property(r"org.gradle.configuration\u002dcache = false"));
        assert!(!property("# org.gradle.configuration-cache = false"));
        assert!(!property("org.gradle.parallel = false"));
    }
}
