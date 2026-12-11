//! Ordinary Gradle runs use a single-use daemon when the client JVM cannot run the build.

use std::{borrow::Cow, path::Path};

pub fn is_gradle(argv: &[String]) -> bool {
    argv.first()
        .and_then(|program| Path::new(program).file_name())
        .is_some_and(|name| name == "gradle" || name == "gradlew")
}

pub(super) fn cold(argv: &[String]) -> Cow<'_, [String]> {
    if !is_gradle(argv) {
        return Cow::Borrowed(argv);
    }
    let operands = argv
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(argv.len());
    let (options, rest) = argv.split_at(operands);
    if options
        .iter()
        .any(|arg| matches!(arg.as_str(), "--foreground" | "--status" | "--stop"))
        || (options.iter().any(|arg| arg == "--no-daemon")
            && !options.iter().any(|arg| arg == "--daemon"))
    {
        return Cow::Borrowed(argv);
    }
    let mut cold: Vec<_> = options
        .iter()
        .filter(|arg| !matches!(arg.as_str(), "--daemon" | "--no-daemon"))
        .cloned()
        .collect();
    cold.insert(1, "--no-daemon".into());
    cold.extend_from_slice(rest);
    Cow::Owned(cold)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn an_explicit_daemon_stays_finite_and_task_operands_stay_intact() {
        let argv = args(&["./gradlew", "--daemon", "test", "--", "--daemon"]);
        assert_eq!(
            cold(&argv).as_ref(),
            args(&["./gradlew", "--no-daemon", "test", "--", "--daemon"])
        );
    }

    #[test]
    fn other_commands_and_gradle_management_keep_their_arguments() {
        for argv in [
            args(&["./script", "gradle"]),
            args(&["/opt/gradle/bin/gradle", "--status"]),
            args(&["gradle", "--no-daemon", "test"]),
        ] {
            assert!(matches!(cold(&argv), Cow::Borrowed(_)));
        }
    }
}
