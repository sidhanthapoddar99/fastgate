//! Identify the launcher and the distribution selected by an official install or wrapper.

use crate::commands::run::warm::identity::{self, Inputs};
use std::ffi::OsString;
use std::io;
use std::path::Path;

pub(super) fn track(
    cwd: &Path,
    executable: &Path,
    arg0: &str,
    env: &impl Fn(&str) -> Option<OsString>,
    inputs: &mut Inputs,
) -> io::Result<()> {
    let folder = executable
        .parent()
        .ok_or_else(|| io::Error::other("the Gradle installation has no folder"))?;
    if Path::new(arg0)
        .file_name()
        .is_some_and(|name| name == "gradlew")
    {
        wrapper(folder, inputs)?;
    } else {
        distribution(folder, inputs)?;
    }
    let path = env("PATH");
    let java = env("JAVA_HOME").map(|home| cwd.join(home).join("bin/java"));
    let java = java.as_deref().unwrap_or_else(|| Path::new("java"));
    let java = java
        .to_str()
        .ok_or_else(|| io::Error::other("the Gradle Java path is not text"))?;
    let (_, installed) = inputs.program(cwd, java, path.as_deref())?;
    if let Some(home) = installed.parent().and_then(Path::parent) {
        inputs.file(&home.join("release"))?;
    }
    Ok(())
}

fn wrapper(folder: &Path, inputs: &mut Inputs) -> io::Result<()> {
    let folder = folder.join("gradle/wrapper");
    let properties = folder.join("gradle-wrapper.properties");
    inputs.file(&properties)?;
    let version = identity::read(&properties)?
        .ok_or_else(|| io::Error::other("the Gradle wrapper version is unavailable"))?;
    inputs.field(version);
    inputs.file(&folder.join("gradle-wrapper.jar"))
}

fn distribution(bin: &Path, inputs: &mut Inputs) -> io::Result<()> {
    let mut launchers = Vec::new();
    let lib = bin.join("../lib");
    for entry in std::fs::read_dir(lib)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| {
            (name.starts_with("gradle-launcher-") || name.starts_with("gradle-cli-main-"))
                && name.ends_with(".jar")
        }) {
            launchers.push(entry.path());
        }
    }
    if launchers.is_empty() {
        return Err(io::Error::other(
            "the installed Gradle version is unavailable",
        ));
    }
    launchers.sort_unstable();
    for launcher in &launchers {
        inputs.file(launcher)?;
    }
    Ok(())
}
