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

pub(super) fn init_inputs(
    cwd: &Path,
    executable: &Path,
    user: Option<&Path>,
    argv: &[String],
    inputs: &mut Inputs,
) -> io::Result<()> {
    if let Some(user) = user {
        for name in ["init.gradle", "init.gradle.kts"] {
            inputs.file(&user.join(name))?;
        }
        init_folder(&user.join("init.d"), inputs)?;
    }
    if executable.file_name().is_some_and(|name| name == "gradle")
        && let Some(install) = executable.parent().and_then(Path::parent)
    {
        init_folder(&install.join("init.d"), inputs)?;
    }
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        let path = match arg.as_str() {
            "-I" | "--init-script" => Some(
                args.next()
                    .ok_or_else(|| io::Error::other("Gradle init script is missing"))?
                    .as_str(),
            ),
            arg => arg
                .strip_prefix("--init-script=")
                .or_else(|| arg.strip_prefix("-I")),
        };
        if let Some(path) = path {
            inputs.file(&cwd.join(path))?;
        }
    }
    Ok(())
}

fn init_folder(dir: &Path, inputs: &mut Inputs) -> io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut scripts = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".gradle") || name.ends_with(".gradle.kts"))
        {
            scripts.push(path);
        }
    }
    scripts.sort_unstable();
    for path in &scripts {
        inputs.file(path)?;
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
