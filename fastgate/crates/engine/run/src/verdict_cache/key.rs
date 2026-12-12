//! What a target's key holds of its runner and environment.

use fastgate_base::env::{
    CASE_LEASE_ENV, JUNIT_ENV, LEASE_ENV, LEASE_ENV_NAMES, RUN_DIR_ENV, TEMP_CONTROL_ENV,
};
use fastgate_workspace::config::{Loaded, RunKind};
use std::{collections::BTreeMap, ffi::OsString};

/// What the target runs, as its key holds it: the runner's kind, folder, budget and timeout, and
/// a command's words or every Rust setting. `None` for a runner with no whole-target proof.
pub(super) fn action(
    loaded: &Loaded,
    run: &fastgate_workspace::config::Run,
) -> Option<Vec<OsString>> {
    let (kind, words) = match &run.kind {
        RunKind::Command { argv, .. } => ("test:command-junit", argv.clone()),
        RunKind::Rust(rust) => ("test:rust", vec![format!("{rust:?}")]),
        _ => return None,
    };
    let mut action = vec![
        kind.into(),
        run.cwd
            .as_deref()
            .unwrap_or(&loaded.root)
            .as_os_str()
            .to_owned(),
        format!("{:?}", run.budget).into(),
        format!("{:?}", run.timeout).into(),
    ];
    action.extend(words.into_iter().map(OsString::from));
    Some(action)
}

/// The environment a key holds. A Rust target's is all of fastgate's, so `rust` also leaves out
/// the machine's grant, which only says how wide the target may run, so a pass made on an idle
/// machine matches on a busy one, and the shell's record of the last folder and command.
pub(super) fn effective_environment(
    environment: &BTreeMap<String, String>,
    rust: bool,
) -> Vec<(OsString, OsString)> {
    // The runner supplies fresh output paths and a lease token even for identical invocations.
    let metered_tmpdir = std::env::var_os(TEMP_CONTROL_ENV).is_some();
    effective_environment_with(environment, rust, metered_tmpdir)
}

fn effective_environment_with(
    environment: &BTreeMap<String, String>,
    rust: bool,
    metered_tmpdir: bool,
) -> Vec<(OsString, OsString)> {
    environment
        .iter()
        .filter(|(name, _)| match name.as_str() {
            "TMPDIR" | TEMP_CONTROL_ENV => !metered_tmpdir,
            RUN_DIR_ENV | JUNIT_ENV | LEASE_ENV => false,
            name => {
                !(rust
                    && (LEASE_ENV_NAMES.contains(&name)
                        || matches!(name, CASE_LEASE_ENV | "OLDPWD" | "_")))
            }
        })
        .map(|(name, value)| (name.into(), value.into()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::action;
    use fastgate_workspace::config::{Find, LoadOptions, load};
    use std::fs;

    const BASE: &str = "[target.t]\nrunner = \"rust\"\npackages = [\"a\"]\n";

    /// The action of target `t` when its table adds `extra` to `BASE`.
    fn action_with(extra: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        // A `.git` folder bounds the walk up to the project file.
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\"]\n",
        )
        .unwrap();
        fs::write(dir.path().join("fastgate.toml"), format!("{BASE}{extra}")).unwrap();
        let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
        // The key spells the checkout's root as one marker, so the fixture's folder is too.
        let root = loaded.root.to_string_lossy().into_owned();
        action(&loaded, &loaded.config.runs["t"])
            .unwrap()
            .iter()
            .map(|word| word.to_string_lossy().replace(&root, "<root>"))
            .collect()
    }

    #[test]
    fn an_unchanged_rust_target_has_the_same_action() {
        assert_eq!(action_with(""), action_with(""));
    }

    #[test]
    fn old_style_and_new_style_configs_produce_identical_action_matching_0_1_214() {
        let load_action = |cfg: &str| {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join(".git")).unwrap();
            fs::write(
                dir.path().join("Cargo.toml"),
                "[workspace]\nmembers = [\"a\"]\n",
            )
            .unwrap();
            fs::write(dir.path().join("fastgate.toml"), cfg).unwrap();
            let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
            let root = loaded.root.to_string_lossy().into_owned();
            action(&loaded, &loaded.config.runs["t"])
                .unwrap()
                .iter()
                .map(|word| word.to_string_lossy().replace(&root, "<root>"))
                .collect::<Vec<_>>()
        };

        // Exact 0.1.214 old-style config with no [rust.test-profile] set.
        let old_plain = "[project]\nid = \"old-pass\"\n[defaults]\ntier = \"fast\"\nbudget = \"30s\"\nfail_fast = true\n[rust]\nbuild-once = true\none-target = \"alone\"\n[target.t]\nrunner = \"rust\"\npackages = [\"a\"]\n";
        let new_plain = "[general]\nid = \"old-pass\"\ntier = \"fast\"\n[test]\nbudget = \"30s\"\nfail-fast = true\n[rust.test]\nbuild-once = true\none-target = \"alone\"\n[target.t]\nrunner = \"rust\"\npackages = [\"a\"]\n";
        let a_old_plain = load_action(old_plain);
        let a_new_plain = load_action(new_plain);
        assert_eq!(a_old_plain, a_new_plain);
        // Must match 0.1.214's exact Debug format (omitting empty test_profile).
        assert_eq!(a_old_plain[0], "test:rust");
        assert_eq!(a_old_plain[1], "<root>");
        assert_eq!(a_old_plain[2], "Some(30s)");
        assert_eq!(a_old_plain[3], "3600s");
        assert!(
            !a_old_plain[4].contains("test_profile"),
            "{}",
            a_old_plain[4]
        );

        // Old-style with [rust.test-profile] vs new-style [rust.test.profile].
        let old_prof = format!(
            "{old_plain}[rust.test-profile]\nopt-level = 0\ndebug = 0\nincremental = true\n"
        );
        let new_prof = format!(
            "{new_plain}[rust.test.profile]\nopt-level = 0\ndebug = 0\nincremental = true\n"
        );
        assert_eq!(load_action(&old_prof), load_action(&new_prof));
    }

    #[test]
    fn each_rust_setting_changes_the_action() {
        let base = action_with("");
        for setting in [
            "features = [\"extra\"]\n",
            "profile = \"release\"\n",
            "run-ignored = \"all\"\n",
            "target-dir = \"build\"\n",
            "lib = true\n",
            "threads = 2\n",
            "filter = \"only\"\n",
            "budget = \"45s\"\n",
            "timeout = \"5m\"\n",
        ] {
            assert_ne!(base, action_with(setting), "{setting}");
        }
    }

    #[test]
    fn every_name_dropped_by_key_or_launcher_is_refused_in_pass_env() {
        use fastgate_base::env::{
            ALL, LAUNCHER_STRIPPED_NAMES, LEASE_ENV_NAMES, TEMP_CONTROL_ENV, TOOL_WIDTH_ENV_NAMES,
        };
        use fastgate_workspace::config::session_environment::can_pass;
        use std::collections::{BTreeMap, BTreeSet};

        let mut candidates = BTreeSet::new();
        candidates.extend(ALL);
        candidates.extend(LEASE_ENV_NAMES);
        candidates.extend(TOOL_WIDTH_ENV_NAMES);
        candidates.extend(LAUNCHER_STRIPPED_NAMES);
        candidates.extend([
            "_",
            TEMP_CONTROL_ENV,
            "TMPDIR",
            "DISPLAY",
            "LANG",
            "_CUSTOM",
        ]);
        let env: BTreeMap<String, String> = candidates
            .iter()
            .map(|&name| (name.to_owned(), "v".to_owned()))
            .collect();

        for rust in [false, true] {
            for metered_tmpdir in [false, true] {
                let kept: BTreeSet<String> =
                    super::effective_environment_with(&env, rust, metered_tmpdir)
                        .into_iter()
                        .map(|(k, _)| k.into_string().unwrap())
                        .collect();
                for name in env.keys() {
                    if !kept.contains(name) {
                        assert!(
                            !can_pass(name),
                            "`{name}` is dropped from the pass key (rust={rust}, metered_tmpdir={metered_tmpdir}) but `can_pass` allowed it"
                        );
                    }
                }
            }
        }
        for name in LAUNCHER_STRIPPED_NAMES {
            assert!(
                !can_pass(name),
                "`{name}` is stripped by the launcher but `can_pass` allowed it"
            );
        }
        for allowed in ["DISPLAY", "LANG", "_CUSTOM"] {
            assert!(can_pass(allowed), "{allowed} should be allowed");
        }
    }
}
