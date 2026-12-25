//! Rustup folding, cwd-sensitive mise configs, rustup overrides, and coordinator handoff tests.

use super::*;
use crate::verdict_cache::tools::SharedMetadata;

fn rustup_checkout(
    folders: &[&str],
    extra_toolchains: &[(&str, &str)],
    overrides_for: &[&str],
) -> (Checkout, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("rustup-env");
    for folder in ["bin", "tc-a/bin", "tc-b/bin", "rustup-home"] {
        fs::create_dir_all(at.join(folder)).unwrap();
    }
    for tc in ["tc-a", "tc-b"] {
        write_exec(
            &at.join(tc).join("bin/rustc"),
            &format!("#!/bin/sh\necho 'rustc {tc}'\n"),
        );
        write_exec(
            &at.join(tc).join("bin/cargo"),
            &format!("#!/bin/sh\necho 'cargo {tc}'\n"),
        );
    }
    let calls = at.join("rustup.calls");
    let rustup_script = format!(
        r#"#!/bin/sh
echo "$1 $2" >> '{calls}'
d="$PWD"
found=""
while [ "$d" != "/" ]; do
  if [ -f "$d/rust-toolchain.toml" ]; then
    found="$d/rust-toolchain.toml"
    break
  fi
  d=$(dirname "$d")
done
tc='{a}'
if [ -n "$found" ] && grep -q '1.86' "$found"; then
  tc='{b}'
fi
case "$PWD" in
  */override-dir) tc='{b}' ;;
esac
printf '%s/%s\n' "$tc" "$2"
"#,
        calls = calls.display(),
        a = at.join("tc-a/bin").display(),
        b = at.join("tc-b/bin").display(),
    );
    write_exec(&at.join("bin/rustup"), &rustup_script);
    fs::hard_link(at.join("bin/rustup"), at.join("bin/cargo")).unwrap();
    fs::hard_link(at.join("bin/rustup"), at.join("bin/rustc")).unwrap();

    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.85.0\"\n",
    )
    .unwrap();
    for (rel, body) in extra_toolchains {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
    fs::write(root.join(".fastgate/fastgate.yaml"), "").unwrap();
    let mut boundary = String::from("paths: ['**']\ncustom:\n");
    let mut names = Vec::new();
    for (i, folder) in folders.iter().enumerate() {
        fs::create_dir_all(root.join(folder)).unwrap();
        boundary.push_str(&format!(
            "  t{i}:\n    type: test\n    run: ['cargo']\n    root: '{folder}'\n    reads: []\n"
        ));
        names.push(format!("all.t{i}"));
    }
    if !overrides_for.is_empty() {
        let mut settings = String::from("[overrides]\n");
        for rel in overrides_for {
            let abs = root.join(rel);
            settings.push_str(&format!("{:?} = \"1.86.0\"\n", abs.to_string_lossy()));
        }
        fs::write(at.join("rustup-home/settings.toml"), settings).unwrap();
    }
    fs::write(root.join(".fastgate/boundaries/all.yaml"), boundary).unwrap();
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let checkout = Checkout {
        names,
        home: Home::fixture(dir.path().join("home")),
        project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
        env: BTreeMap::from([
            (
                "PATH".to_owned(),
                format!(
                    "{}:{}",
                    at.join("bin").display(),
                    crate::verdict_cache::test_path::host()
                ),
            ),
            (
                "RUSTUP_HOME".to_owned(),
                at.join("rustup-home").display().to_string(),
            ),
        ]),
        loaded,
        dir,
    };
    (checkout, calls)
}

#[test]
fn a_rust_toolchain_toml_in_a_folder_between_splits_rustup_answers() {
    let (checkout, calls) = rustup_checkout(
        &["crates/a", "crates/b", "crates/mid/x", "crates/mid/y"],
        &[(
            "crates/mid/rust-toolchain.toml",
            "[toolchain]\nchannel = \"1.86.0\"\n",
        )],
        &[],
    );
    let languages = Languages::new();
    let claim = checkout.claim("look-rustup");
    let mut run = checkout.run(&checkout.home, &claim, &languages);
    run.snapshot_threads = Some(4);
    let decided = run.decide_all(&checkout.asked(&checkout.names));
    assert_eq!(
        decided.snapshots.len(),
        4,
        "{:?}",
        run.decisions.keys().collect::<Vec<_>>()
    );
    let asked = fs::read_to_string(&calls).unwrap();
    assert_eq!(
        asked.lines().count(),
        2,
        "rustup asked once for root and once for crates/mid, got:\n{asked}"
    );
    assert_eq!(decided.snapshots["all.t0"], decided.snapshots["all.t1"]);
    assert_eq!(decided.snapshots["all.t2"], decided.snapshots["all.t3"]);
    assert_ne!(decided.snapshots["all.t0"], decided.snapshots["all.t2"]);
}

#[test]
fn rustup_override_in_settings_toml_splits_overridden_folder() {
    let (checkout, calls) = rustup_checkout(
        &["crates/a", "crates/b", "crates/override-dir"],
        &[],
        &["crates/override-dir"],
    );
    let languages = Languages::new();
    let claim = checkout.claim("look-override");
    let mut run = checkout.run(&checkout.home, &claim, &languages);
    run.snapshot_threads = Some(4);
    let decided = run.decide_all(&checkout.asked(&checkout.names));
    assert_eq!(decided.snapshots.len(), 3);
    let asked = fs::read_to_string(&calls).unwrap();
    assert_eq!(
        asked.lines().count(),
        2,
        "rustup asked once for root and once for overridden folder, got:\n{asked}"
    );
    assert_eq!(decided.snapshots["all.t0"], decided.snapshots["all.t1"]);
    assert_ne!(decided.snapshots["all.t0"], decided.snapshots["all.t2"]);
}

#[test]
fn cwd_sensitive_mise_config_asks_each_folder_for_itself() {
    let folders = ["pkgs/a", "pkgs/b", "pkgs/c"];
    let root_mise = "[tools]\nrust = \"1.85\"\n[env]\nHERE = \"{{ cwd }}\"\n";
    let (c, calls) = mise_checkout_with_root(root_mise, &folders, &[]);
    let languages = Languages::new();
    let claim = c.claim("look-cwd-sensitive");
    let mut run = c.run(&c.home, &claim, &languages);
    run.snapshot_threads = Some(4);
    let decided = run.decide_all(&c.asked(&c.names));
    assert_eq!(decided.snapshots.len(), 3);
    assert_eq!(count_calls(&calls, "env"), 3, "each folder asks mise env");
    assert_ne!(decided.snapshots["all.t0"], decided.snapshots["all.t1"]);
}

#[test]
fn coordinator_exports_keyed_mise_env_digest_without_raw_values() {
    let folders = ["pkgs/a", "pkgs/b"];
    let (c, calls) = mise_checkout(&folders, &[]);
    let languages = Languages::new();
    let claim1 = c.claim("coord-mise");
    let mut coord = c.run(&c.home, &claim1, &languages);
    coord.record_shared_metadata();
    let decided = coord.decide_all(&c.asked(&c.names));
    assert_eq!(decided.snapshots.len(), 2);
    assert_eq!(count_calls(&calls, "env"), 1);

    let shared = coord.shared_metadata();
    assert!(!shared.is_empty(), "coordinator recorded mise env digest");
    let json = serde_json::to_string(&shared).unwrap();
    assert!(
        !json.contains("super-secret-mise-token"),
        "raw mise variable values must never be serialized: {json}"
    );
    let decoded: SharedMetadata = serde_json::from_str(&json).unwrap();
    assert!(!decoded.is_empty(), "mise_env digest survived round-trip");
    let claim2 = c.claim("worker-mise");
    let mut worker = c.run(&c.home, &claim2, &languages);
    worker.with_shared_metadata(decoded);
    let quiet_before = fastgate_base::started::Mark::BEGINNING.quiet();
    let _ = worker.decide_all(&c.asked(&c.names));
    let quiet_after = fastgate_base::started::Mark::BEGINNING.quiet();
    let seen = count_calls(&calls, "env");
    if quiet_before && quiet_after {
        assert_eq!(seen, 1, "quiet worker reused coordinator mise env digest");
    } else if !quiet_before {
        assert_eq!(
            seen, 2,
            "non-quiet process must not reuse mise env digest across runs"
        );
    } else {
        assert!((1..=2).contains(&seen), "unexpected env count: {seen}");
    }
}
