use super::identity::Inputs;
use fast_gate_run::command::gradle::is_gradle;
use std::ffi::OsString;
use std::{io, path::Path};

mod configuration;
mod installation;

const IDLE_MS: u32 = 40_000;

pub(super) fn eligible(argv: &[String]) -> bool {
    is_gradle(argv)
        && !options(argv).iter().any(|arg| {
            matches!(
                arg.as_str(),
                "--no-daemon" | "--foreground" | "--status" | "--stop" | "--continuous" | "-t"
            ) || arg.contains("org.gradle.daemon.registry.base")
                || arg.contains("org.gradle.daemon.idletimeout")
        })
}

pub(super) fn evidence(
    cwd: &Path,
    argv: &[String],
    env: impl Fn(&str) -> Option<OsString>,
    inputs: &mut Inputs,
) -> io::Result<bool> {
    if custom_layout(options(argv), &env) {
        return Err(io::Error::other(
            "the Gradle property locations could not be verified",
        ));
    }
    let (_, gradle) = inputs.program(cwd, &argv[0], env("PATH").as_deref())?;
    installation::track(cwd, &gradle, &argv[0], &env, inputs)?;
    let user = configuration::user_home(cwd, &env);
    installation::init_inputs(cwd, &gradle, user.as_deref(), options(argv), inputs)?;
    let properties = configuration::paths(cwd, &gradle, &env);
    for path in &properties {
        inputs.file(path)?;
    }
    configuration::unset(options(argv), &properties, &env)
}

fn custom_layout(argv: &[String], env: &impl Fn(&str) -> Option<OsString>) -> bool {
    let paths = [
        "-g",
        "-p",
        "-c",
        "-b",
        "--gradle-user-home",
        "--project-dir",
        "--settings-file",
        "--build-file",
        "-Dgradle.user.home",
        "-Duser.home",
    ];
    argv.iter()
        .skip(1)
        .any(|arg| paths.iter().any(|flag| arg.starts_with(flag)))
        || [
            "GRADLE_OPTS",
            "JAVA_OPTS",
            "JAVA_TOOL_OPTIONS",
            "JDK_JAVA_OPTIONS",
        ]
        .into_iter()
        .filter_map(env)
        .any(|value| value.to_string_lossy().contains("user.home"))
}

pub(super) fn warm(
    mut argv: Vec<String>,
    scratch: &Path,
    width: u32,
    configuration_cache: bool,
) -> io::Result<Vec<String>> {
    let init = scratch.join("fast-gate.init.gradle");
    let script = script(options(&argv));
    std::fs::write(&init, script)?;
    let registry = std::path::absolute(scratch.join("gradle-daemons"))?;
    let registry = registry
        .to_str()
        .ok_or_else(|| io::Error::other("the daemon folder is not text"))?;
    let init = init
        .to_str()
        .ok_or_else(|| io::Error::other("the init script path is not text"))?;
    let mut overrides = vec![
        "--daemon".to_owned(),
        format!("-Dorg.gradle.daemon.registry.base={registry}"),
        format!("-Dorg.gradle.daemon.idletimeout={IDLE_MS}"),
        "--init-script".to_owned(),
        init.to_owned(),
    ];
    if !has(options(&argv), &["--max-workers"]) {
        overrides.push(format!("--max-workers={width}"));
    }
    if configuration_cache {
        overrides.push("--configuration-cache".into());
    }
    argv.splice(1..1, overrides);
    Ok(argv)
}

fn options(argv: &[String]) -> &[String] {
    &argv[..argv
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(argv.len())]
}

fn has(argv: &[String], flags: &[&str]) -> bool {
    argv.iter()
        .any(|arg| flags.contains(&arg.split('=').next().unwrap_or(arg)))
}

fn script(argv: &[String]) -> String {
    let defaults = [
        (
            "parallel",
            "org.gradle.parallel",
            &["--parallel", "--no-parallel"][..],
        ),
        (
            "buildCache",
            "org.gradle.caching",
            &["--build-cache", "--no-build-cache"][..],
        ),
    ];
    let defaults = defaults
        .map(|(name, key, flags)| {
            let enabled =
                !has(argv, flags) && !has(argv, &[&format!("-D{key}"), &format!("-P{key}")]);
            format!("def {name} = {enabled}\n")
        })
        .concat();
    defaults + include_str!("gradle.init.gradle")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn editing_gradle_properties_or_the_wrapper_pin_changes_scope_identity() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let wrapper = make_wrapper(root);
        let (original, enabled) = probe(root);
        assert!(enabled);
        std::fs::write(
            root.join("gradle.properties"),
            "org.gradle.configuration-cache=false\n",
        )
        .unwrap();
        let (configured, enabled) = probe(root);
        assert_ne!(original, configured);
        assert!(!enabled);
        std::fs::write(wrapper, "distributionUrl=gradle-8.10-bin.zip\n").unwrap();
        assert_ne!(configured, probe(root).0);
    }

    fn make_wrapper(root: &Path) -> std::path::PathBuf {
        let wrapper = root.join("gradle/wrapper/gradle-wrapper.properties");
        std::fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
        std::fs::write(&wrapper, "distributionUrl=gradle-8.9-bin.zip\n").unwrap();
        std::fs::create_dir(root.join("bin")).unwrap();
        for executable in [root.join("gradlew"), root.join("bin/java")] {
            std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        wrapper
    }

    fn probe(root: &Path) -> (String, bool) {
        let mut inputs = Inputs::default();
        let env = |key: &str| (key == "JAVA_HOME").then(|| root.as_os_str().to_owned());
        let enabled =
            evidence(root, &["./gradlew".into(), "test".into()], env, &mut inputs).unwrap();
        (inputs.finish(), enabled)
    }
}
