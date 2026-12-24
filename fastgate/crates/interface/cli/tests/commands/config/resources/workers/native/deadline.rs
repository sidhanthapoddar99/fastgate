//! A copy's deadline is the time its target has left, and a target that waits loses none of it.
use super::*;

/// How long the other build holds the run's turn, past the time cap of the target that waits.
const HELD: u32 = 17;
const CAP: &str = "15s";

/// `a` starts at once and waits while `b` builds for longer than `a` may run. Its cases then still
/// get their copies, because the time of another target's build is not its own. Its first call of
/// Cargo waits until `b` builds, so that `b` has the turn. Fastgate's own questions do not wait.
#[test]
fn a_case_gets_its_copy_after_its_target_waited_past_its_cap() {
    fixture(RUST, 2, |p, log, env| {
        let root = p.dir.path();
        let (held, freed) = (log.with_extension("held"), log.with_extension("freed"));
        let (held, freed) = (held.to_str().unwrap(), freed.to_str().unwrap());
        let events = log.to_str().unwrap();
        common::write(
            root,
            ".fastgate/boundaries/api.toml",
            &format!(
                r#"paths = ["**"]
[target.a]
runner = "rust"
lib = true
parallel = true
timeout = "{CAP}"
resources = ["web"]
env = {{ LOG = '{events}' }}
wrap = ["sh", "-c", '[ "$1" != metadata ] || while [ ! -e "{held}" ]; do sleep 0.05; done; exec "$0" "$@"']
[target.b]
runner = "rust"
manifest = "slow/Cargo.toml"
lib = true
parallel = true
"#
            ),
        );
        common::write(
            root,
            "build.rs",
            &format!("fn main() {{ assert!(std::path::Path::new({freed:?}).exists()); }}\n"),
        );
        common::write(
            root,
            "slow/Cargo.toml",
            "[package]\nname='slow'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        );
        common::write(root, "slow/src/lib.rs", "#[test]\nfn quick() {}\n");
        common::write(
            root,
            "slow/build.rs",
            &format!(
                "fn main() {{\n    std::fs::write({held:?}, \"\").unwrap();\n    \
                 std::thread::sleep(std::time::Duration::from_secs({HELD}));\n    \
                 std::fs::write({freed:?}, \"\").unwrap();\n}}\n"
            ),
        );
        common::fixture::lock(&root.join("slow"), "slow");
        common::commit(root, "one target builds past the other's cap");
        let (doc, out) = p.json(&["run", "a", "b", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        let text = fs::read_to_string(log).unwrap();
        assert_eq!(text.lines().count(), 8, "{text}");
        assert_ne!(
            assert_cycle(&text, "storage::one"),
            assert_cycle(&text, "storage::two")
        );
    });
}

/// The time stands still only for a wait. A case that hangs in its own test still ends at the cap.
#[test]
fn a_case_that_hangs_ends_at_its_targets_cap_and_gives_its_copy_back() {
    fixture(RUST, 1, |p, log, env| {
        let root = p.dir.path();
        let path = root.join(".fastgate/boundaries/api.toml");
        let capped = fs::read_to_string(&path).unwrap() + &format!("timeout='{CAP}'\n");
        fs::write(path, capped).unwrap();
        common::write(
            root,
            "src/lib.rs",
            "#[test]\nfn hangs() { std::thread::sleep(std::time::Duration::from_secs(120)); }\n",
        );
        common::commit(root, "a case that hangs");
        let began = std::time::Instant::now();
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(!out.status.success(), "{doc:#}");
        assert!(began.elapsed().as_secs() < 100, "it ran to its own end");
        let text = fs::read_to_string(log).unwrap_or_else(|_| panic!("no copy: {doc:#}"));
        assert!(text.contains("start") && text.contains("stop"), "{text}");
        let (left, _) = p.json(&["resources", "status", "--json"], env);
        assert_eq!(left["resources"], serde_json::json!([]), "{left}");
    });
}
