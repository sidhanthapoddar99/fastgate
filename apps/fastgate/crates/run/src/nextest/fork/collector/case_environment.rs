//! Records the provenance of scheduler variables and fingerprints ordinary case values.

use super::super::native::Setup;
use fastgate_process::process::capture::CASE_LEASE_ENV;
use nextest_runner::{
    list::{TestInstance, TestList},
    managed::Managed,
};
use sha2::{Digest, Sha256};
use std::{ffi::OsStr, fmt::Write as _, process::Command};

const RUNNER_SET: &[&str] = &[
    "NEXTEST_RUN_ID",
    "NEXTEST_TEST_GLOBAL_SLOT",
    "NEXTEST_TEST_GROUP_SLOT",
    "NEXTEST_TEST_GROUP",
    "NEXTEST_TEST_THREADS",
    "NEXTEST_ATTEMPT",
    "NEXTEST_ATTEMPT_ID",
];

const VALUES: &[&str] = &[
    "NEXTEST",
    "NEXTEST_EXECUTION_MODE",
    "NEXTEST_PROFILE",
    "NEXTEST_TEST_PHASE",
    "NEXTEST_RUN_MODE",
    "NEXTEST_BINARY_ID",
    "NEXTEST_TEST_NAME",
    "NEXTEST_TOTAL_ATTEMPTS",
    "NEXTEST_STRESS_CURRENT",
    "NEXTEST_STRESS_TOTAL",
    "NEXTEST_WORKSPACE_ROOT",
    "NEXTEST_VERSION",
    "NEXTEST_REQUIRED_VERSION",
    "NEXTEST_RECOMMENDED_VERSION",
    // An explicit RUST_TEST_THREADS on this pinned fork's final command comes
    // from an ordinary environment override.
    "RUST_TEST_THREADS",
];

const VALUE_PREFIXES: &[&str] = &["NEXTEST_BIN_EXE_", "NEXTEST_LD_", "NEXTEST_DYLD_"];
const EXPLICIT_CHILD_ENVIRONMENT: &str = "explicit-child-environment";
const RUNNER_SET_MARKER: &str = "runner-set";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Treatment {
    RunnerSet,
    Value,
    Unclassified,
    Outside,
}

fn treatment(name: &OsStr) -> Treatment {
    let text = name.as_encoded_bytes();
    let classified = name.to_str().and_then(|name| {
        if RUNNER_SET.contains(&name) {
            return Some(Treatment::RunnerSet);
        }
        let value = VALUES.contains(&name)
            || VALUE_PREFIXES.iter().any(|prefix| {
                name.strip_prefix(prefix)
                    .is_some_and(|suffix| !suffix.is_empty())
            });
        value.then_some(Treatment::Value)
    });
    classified.unwrap_or_else(|| {
        if text == b"NEXTEST" || text.starts_with(b"NEXTEST_") {
            Treatment::Unclassified
        } else {
            Treatment::Outside
        }
    })
}

/// Predict the case fingerprint from the same command assembly as the executor.
pub(in crate::nextest::fork) fn predict(
    setup: &Setup<'_>,
    list: &TestList<'_>,
    test: &TestInstance<'_>,
    managed_lease: Option<&str>,
) -> Option<[u8; 32]> {
    let mut command = test.preview_named_command(setup.launch, list, setup.profile)?;
    Managed::apply_case_lease(&mut command, managed_lease);
    Some(fingerprint(&capture(&command, managed_lease)?))
}

pub(super) fn capture_verified(
    command: &Command,
    managed_lease: Option<&str>,
    expected: &[u8; 32],
) -> Option<Vec<(String, String)>> {
    capture(command, managed_lease).filter(|facts| fingerprint(facts) == *expected)
}

pub(in crate::nextest::fork) fn fingerprint(facts: &[(String, String)]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"fastgate case environment v1\0");
    for (name, value) in facts {
        word(&mut hash, OsStr::new(name));
        word(&mut hash, OsStr::new(value));
    }
    hash.finalize().into()
}

/// Read the exact final case command assembled by the fork. Setup scripts
/// reject the fork's reserved NEXTEST names.
pub(in crate::nextest::fork) fn capture(
    command: &Command,
    managed_lease: Option<&str>,
) -> Option<Vec<(String, String)>> {
    let mut facts = Vec::new();
    let mut extra = Vec::new();
    for (name, value) in command.get_envs() {
        if name == CASE_LEASE_ENV
            && managed_lease.is_some_and(|expected| value == Some(OsStr::new(expected)))
        {
            facts.push((CASE_LEASE_ENV.to_owned(), RUNNER_SET_MARKER.to_owned()));
            continue;
        }
        let value = match treatment(name) {
            Treatment::RunnerSet => {
                value?;
                RUNNER_SET_MARKER.to_owned()
            }
            Treatment::Value => value.map_or_else(|| "unset".to_owned(), fingerprint_value),
            Treatment::Unclassified => return None,
            Treatment::Outside => {
                extra.push((name, value));
                continue;
            }
        };
        facts.push((name.to_str()?.to_owned(), value));
    }
    facts.push((
        EXPLICIT_CHILD_ENVIRONMENT.to_owned(),
        fingerprint_extra(extra),
    ));
    facts.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    Some(facts)
}

fn fingerprint_value(value: &OsStr) -> String {
    digest_text(Sha256::digest(value.as_encoded_bytes()).into())
}

fn fingerprint_extra(mut extra: Vec<(&OsStr, Option<&OsStr>)>) -> String {
    extra.sort_unstable_by_key(|&(name, _)| name);
    let mut hash = Sha256::new();
    hash.update(b"fastgate explicit case environment changes\0");
    for (name, value) in extra {
        word(&mut hash, name);
        hash.update([u8::from(value.is_some())]);
        if let Some(value) = value {
            word(&mut hash, value);
        }
    }
    digest_text(hash.finalize().into())
}

fn word(hash: &mut Sha256, value: &OsStr) {
    let value = value.as_encoded_bytes();
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value);
}

fn digest_text(digest: [u8; 32]) -> String {
    let mut result = String::from("sha256:");
    for byte in digest {
        write!(result, "{byte:02x}").expect("writing to a String cannot fail");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_requires_the_previewed_effective_environment() {
        let mut preview = Command::new("case");
        preview
            .env("NEXTEST_TEST_GLOBAL_SLOT", "0")
            .env("NEXTEST_PROFILE", "default");
        Managed::apply_case_lease(&mut preview, Some("preview-lease"));
        let expected = fingerprint(&capture(&preview, Some("preview-lease")).unwrap());

        let mut actual = Command::new("case");
        actual
            .env("NEXTEST_TEST_GLOBAL_SLOT", "17")
            .env("NEXTEST_PROFILE", "default");
        Managed::apply_case_lease(&mut actual, Some("verified-lease"));
        assert!(capture_verified(&actual, Some("verified-lease"), &expected).is_some());
        assert!(capture_verified(&actual, Some("other-lease"), &expected).is_none());

        actual.env("NEXTEST_PROFILE", "ci");
        assert!(capture_verified(&actual, Some("verified-lease"), &expected).is_none());
    }

    #[test]
    fn matching_managed_case_leases_keep_only_runner_provenance() {
        let mut case = Command::new("case");
        case.env(CASE_LEASE_ENV, "managed-lease-one");
        let first = capture(&case, Some("managed-lease-one")).unwrap();
        assert!(
            first
                .iter()
                .any(|(name, value)| { name == CASE_LEASE_ENV && value == RUNNER_SET_MARKER })
        );
        assert!(
            !serde_json::to_string(&first)
                .unwrap()
                .contains("managed-lease-one")
        );
        case.env(CASE_LEASE_ENV, "managed-lease-two");
        assert_eq!(capture(&case, Some("managed-lease-two")).unwrap(), first);
        assert_eq!(
            case.get_envs().next(),
            Some((
                OsStr::new(CASE_LEASE_ENV),
                Some(OsStr::new("managed-lease-two")),
            )),
        );
    }

    #[test]
    fn all_other_fastgate_overrides_remain_ordinary() {
        let mut case = Command::new("case");
        case.env(CASE_LEASE_ENV, "outside-input");
        let explicit = capture(&case, None).unwrap();
        assert_eq!(
            capture(&case, Some("different-managed-lease")).unwrap(),
            explicit
        );
        assert!(explicit.iter().all(|(name, _)| name != CASE_LEASE_ENV));
        case.env(CASE_LEASE_ENV, "changed-input");
        assert_ne!(capture(&case, None).unwrap(), explicit);
        let matched = capture(&case, Some("changed-input")).unwrap();
        case.env("FASTGATE_OTHER_INPUT", "changed");
        assert_ne!(capture(&case, Some("changed-input")).unwrap(), matched);
    }

    #[test]
    fn unknown_nextest_setting_refuses_only_the_facts() {
        let mut case = Command::new("case");
        case.env("NEXTEST_NEW_OPTION", "unclassified");
        assert!(capture(&case, None).is_none());
        assert_eq!(
            case.get_envs().next(),
            Some((
                OsStr::new("NEXTEST_NEW_OPTION"),
                Some(OsStr::new("unclassified"))
            )),
        );
    }

    #[test]
    fn only_the_forks_dynamic_facts_can_change_without_changing_the_binding() {
        let mut case = Command::new("case");
        case.env("NEXTEST_RUN_ID", "first")
            .env("NEXTEST_TEST_THREADS", "4")
            .env("RUST_TEST_THREADS", "6")
            .env("NEXTEST_BIN_EXE_process", "/some/build/process");
        let first = capture(&case, None).unwrap();
        case.env("NEXTEST_RUN_ID", "second")
            .env("NEXTEST_TEST_THREADS", "16");
        assert_eq!(capture(&case, None).unwrap(), first);
        case.env("RUST_TEST_THREADS", "16");
        let explicit_width = capture(&case, None).unwrap();
        assert_ne!(explicit_width, first);
        case.env_remove("RUST_TEST_THREADS");
        assert_ne!(capture(&case, None).unwrap(), explicit_width);
    }

    #[test]
    fn other_explicit_values_are_hashed_together_without_leaking_names_or_paths() {
        let mut case = Command::new("case");
        case.env("PATH", "/example/private/bin")
            .env("PRIVATE_BUILD_VALUE", "comparison-fixture");
        let first = capture(&case, None).unwrap();
        let serialized = serde_json::to_string(&first).unwrap();
        assert!(!serialized.contains("/example/private/bin"));
        assert!(!serialized.contains("PRIVATE_BUILD_VALUE"));
        assert!(!serialized.contains("comparison-fixture"));
        case.env("PATH", "");
        let empty = capture(&case, None).unwrap();
        assert_ne!(empty, first);
        case.env_remove("PATH");
        assert_ne!(capture(&case, None).unwrap(), empty);
    }

    const VENDOR: &[(&str, &str)] = &[
        (
            "managed",
            include_str!("../../../../../../../../vendor/nextest/nextest-runner/src/managed.rs"),
        ),
        (
            "test_command",
            include_str!(
                "../../../../../../../../vendor/nextest/nextest-runner/src/test_command.rs"
            ),
        ),
        (
            "executor",
            include_str!(
                "../../../../../../../../vendor/nextest/nextest-runner/src/runner/executor.rs"
            ),
        ),
        (
            "version",
            include_str!("../../../../../../../../vendor/nextest/nextest-runner/src/runner/imp.rs"),
        ),
        (
            "discovery",
            include_str!(
                "../../../../../../../../vendor/nextest/nextest-runner/src/list/test_list.rs"
            ),
        ),
    ];

    // The pinned fork constructs only these literal format strings dynamically.
    // Changing the formatter or adding another dynamic export requires a fresh review.
    fn known_format(file: &str, name: &str) -> bool {
        file == "test_command"
            && matches!(
                name,
                "NEXTEST_BIN_EXE_{name}"
                    | "NEXTEST_BIN_EXE_{with_underscores}"
                    | "NEXTEST_{k}"
                    | "NEXTEST_{}"
            )
    }

    fn check_fastgate_exports(file: &str, source: &str) {
        for (at, _) in source.match_indices("\"FASTGATE_") {
            let name = source[at + 1..].split_once('"').unwrap().0;
            assert!(
                file == "managed" && name == CASE_LEASE_ENV,
                "unclassified runner environment export {name} in {file}"
            );
        }
        if file == "managed" {
            // This setter uses a shared constant instead of an environment name literal.
            assert_eq!(CASE_LEASE_ENV, "FASTGATE_LEASE_CASE");
            assert!(source.contains("command.env(CASE_LEASE_ENV, lease);"));
            assert_eq!(
                source.matches(".env(").count() + source.matches(".envs(").count(),
                1,
                "the managed scope changed its environment setters"
            );
        }
    }

    #[test]
    fn all_vendored_case_environment_exports_have_a_rule() {
        for (file, source) in VENDOR {
            check_fastgate_exports(file, source);
            for (at, _) in source.match_indices("\"NEXTEST") {
                let name = source[at + 1..].split_once('"').unwrap().0;
                // Comments also mention the two known dynamic prefixes themselves.
                let covered = VALUE_PREFIXES.contains(&name)
                    || known_format(file, name)
                    || matches!(
                        treatment(OsStr::new(name)),
                        Treatment::RunnerSet | Treatment::Value
                    );
                assert!(
                    covered,
                    "unclassified nextest environment export {name} in {file}"
                );
            }
            // An explicit Rust test width on this command is currently an ordinary input.
            assert!(
                !source.contains("\"RUST_TEST_THREADS\""),
                "recheck the RUST_TEST_THREADS setter in {file}"
            );
        }
    }
}
