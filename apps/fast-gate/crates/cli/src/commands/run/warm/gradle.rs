use fast_gate_run::command::gradle::is_gradle;
use std::{io, path::Path};

mod configuration;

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

pub(super) fn warm(mut argv: Vec<String>, scratch: &Path, width: u32) -> io::Result<Vec<String>> {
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
    if configuration::unset(options(&argv))? {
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
