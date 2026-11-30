//! The Cargo build selectors and libtest case selection of a plain test run.

use crate::contract::Filter;
use fast_gate_config::project::RunIgnored;
use fast_gate_config::{CargoTest, CargoTestScope};

/// Cargo argument vector up to the libtest arguments separator.
pub fn build_command(settings: &CargoTest) -> Vec<String> {
    let mut argv = [
        "cargo",
        "test",
        "--no-fail-fast",
        "--message-format",
        "json-render-diagnostics",
    ]
    .map(String::from)
    .to_vec();
    argv.extend(crate::cargo_args(&settings.build, "--profile"));
    match settings.scope {
        CargoTestScope::Doc => argv.push("--doc".into()),
        CargoTestScope::Default => argv.extend(crate::cargo_target_args(&settings.build.targets)),
    }
    argv
}

/// Arguments sent to executable and documentation test harnesses.
pub fn harness_args(settings: &CargoTest, width: u32, filter: Option<&Filter>) -> Vec<String> {
    let width = crate::test_width(settings.threads, width);
    let mut argv = [
        "-Z",
        "unstable-options",
        "--format",
        "json",
        "--report-time",
        "--test-threads",
    ]
    .map(String::from)
    .to_vec();
    argv.push(width.to_string());
    match settings.run_ignored {
        RunIgnored::Default => (),
        RunIgnored::Only => argv.push("--ignored".into()),
        RunIgnored::All => argv.push("--include-ignored".into()),
    }
    if let Some(filter) = filter {
        // A second separator makes a filter beginning with a dash a case name.
        if matches!(filter, Filter::Case(_)) {
            argv.push("--exact".into());
        }
        let name = match filter {
            Filter::Holds(name) => name,
            Filter::Case(id) => id.name(),
        };
        argv.extend(["--".into(), name.to_owned()]);
    }
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> CargoTest {
        CargoTest {
            build: fast_gate_config::RustBuild {
                manifest: "workspace/Cargo.toml".into(),
                manifest_declared: "Cargo.toml".into(),
                packages: vec!["service".into()],
                features: vec!["portable".into(), "db".into()],
                target_dir: Some("build/test".into()),
                profile: Some("verification-native".into()),
                targets: fast_gate_config::RustTargets {
                    lib: true,
                    named: vec!["integration".into()],
                    ..Default::default()
                },
            },
            run_ignored: RunIgnored::Only,
            threads: Some(4.try_into().unwrap()),
            scope: CargoTestScope::Default,
        }
    }

    #[test]
    fn cargo_build_options_stop_before_the_harness() {
        assert_eq!(
            build_command(&settings()),
            [
                "cargo",
                "test",
                "--no-fail-fast",
                "--message-format",
                "json-render-diagnostics",
                "--locked",
                "--manifest-path",
                "workspace/Cargo.toml",
                "-p",
                "service",
                "--features",
                "portable,db",
                "--target-dir",
                "build/test",
                "--profile",
                "verification-native",
                "--lib",
                "--test",
                "integration"
            ]
        );
        let mut doc = settings();
        doc.scope = CargoTestScope::Doc;
        assert!(build_command(&doc).ends_with(&["--doc".to_owned()]));
    }

    #[test]
    fn the_harness_keeps_ignored_policy_width_and_a_literal_filter() {
        let filter = Filter::Holds("--help".into());
        assert_eq!(
            harness_args(&settings(), 8, Some(&filter)),
            [
                "-Z",
                "unstable-options",
                "--format",
                "json",
                "--report-time",
                "--test-threads",
                "4",
                "--ignored",
                "--",
                "--help"
            ]
        );
        let mut all = settings();
        all.run_ignored = RunIgnored::All;
        assert!(harness_args(&all, 2, None).ends_with(&["2".into(), "--include-ignored".into()]));
    }
}
