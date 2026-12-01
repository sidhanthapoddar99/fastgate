//! Gradle chooses its configuration-cache controller before evaluating init scripts.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

const KEYS: [&str; 2] = [
    "org.gradle.configuration-cache",
    "org.gradle.unsafe.configuration-cache",
];

pub(super) fn unset(argv: &[String]) -> io::Result<bool> {
    if argv.iter().any(|arg| {
        arg.contains("configuration-cache")
            || arg.starts_with("-g")
            || arg.starts_with("-p")
            || arg.starts_with("-c")
            || arg.starts_with("--gradle-user-home")
            || arg.starts_with("--project-dir")
            || arg.starts_with("--settings-file")
            || arg.starts_with("-Dgradle.user.home")
    }) || environment_has_override()
    {
        return Ok(false);
    }
    for path in properties(argv)? {
        if configured(&path)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn environment_has_override() -> bool {
    KEYS.iter()
        .any(|key| std::env::var_os(format!("ORG_GRADLE_PROJECT_{key}")).is_some())
        || [
            "GRADLE_OPTS",
            "JAVA_OPTS",
            "JAVA_TOOL_OPTIONS",
            "JDK_JAVA_OPTIONS",
        ]
        .iter()
        .filter_map(std::env::var_os)
        .any(|value| {
            let value = value.to_string_lossy();
            KEYS.iter().any(|key| value.contains(key)) || value.contains("user.home")
        })
}

fn properties(argv: &[String]) -> io::Result<Vec<PathBuf>> {
    let cwd = std::env::current_dir()?;
    let root = cwd
        .ancestors()
        .find(|path| {
            path.join("settings.gradle").exists() || path.join("settings.gradle.kts").exists()
        })
        .unwrap_or(&cwd);
    let user = std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".gradle")));
    let gradle = std::env::var_os("GRADLE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            let program = Path::new(argv.first()?);
            (program.file_name()? == "gradle")
                .then(|| program.parent()?.parent().map(Path::to_owned))
                .flatten()
        });
    Ok([Some(root.to_owned()), Some(cwd), user, gradle]
        .into_iter()
        .flatten()
        .map(|path| path.join("gradle.properties"))
        .collect())
}

fn configured(path: &Path) -> io::Result<bool> {
    const LIMIT: u64 = 256 * 1024;
    use rustix::fs::{Mode, OFlags, open};
    let file = match open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::empty(),
    ) {
        Ok(file) => std::fs::File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(rustix::io::Errno::LOOP) => return Ok(true),
        Err(error) => return Err(error.into()),
    };
    let reader = match file.metadata() {
        Ok(info) if info.is_file() => file,
        Ok(_) => return Ok(true),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    reader.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Ok(true);
    }
    Ok(String::from_utf8_lossy(&bytes).lines().any(property))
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
