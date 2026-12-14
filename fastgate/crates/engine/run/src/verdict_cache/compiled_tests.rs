//! The stamps a pass takes for what its build read beyond the declared inputs.

use super::compiled::extra_compiled_stamps;
use super::shared_build_tests::snapshot_fixture;
use crate::contract::{CompiledDigest, CompiledInputs};
use fastgate_cache::input::{InputKind, declared_input, verify_inputs_at};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime};

#[test]
fn extra_compiled_stamps_catch_each_change_to_what_the_build_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("fastgate.toml"),
        "[target.a]\nrunner = 'command'\ncommand = ['true']\ncache-inputs = 'declared'\nreads = ['in.txt']\n",
    )
    .unwrap();
    std::fs::write(root.join("in.txt"), "ok").unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(init.success());
    std::fs::create_dir_all(root.join("proto")).unwrap();
    std::fs::write(root.join("proto/a.proto"), "a").unwrap();
    std::fs::create_dir_all(root.join("pkg")).unwrap();

    let snap = snapshot_fixture("rustc 1.100.1", root);
    let (own, launched) = (BTreeMap::new(), BTreeMap::new());

    // 1. Watched folder: adding a new file must invalidate the stored stamp.
    let compiled_dir = CompiledInputs {
        files: BTreeMap::from([
            (root.join("proto"), CompiledDigest::Dir),
            (
                root.join("proto/a.proto"),
                CompiledDigest::File(Sha256::digest(b"a").into()),
            ),
        ]),
        ..Default::default()
    };
    let dir_stamps = extra_compiled_stamps(&compiled_dir, root, &snap.inputs, (&own, &launched))
        .expect("watched folder stamps");
    assert!(
        !dir_stamps.is_empty(),
        "watched folder must produce a stamp"
    );
    std::fs::write(root.join("proto/b.proto"), "b").unwrap();
    assert!(
        verify_inputs_at(
            root,
            &dir_stamps,
            Instant::now() + Duration::from_secs(5),
            SystemTime::now()
        )
        .is_err(),
        "adding a file to a watched folder must invalidate the pass"
    );

    let why =
        extra_compiled_stamps(&compiled_dir, root, &snap.inputs, (&own, &launched)).unwrap_err();
    assert!(
        why.contains("changed after the build read it"),
        "a folder the build did not read in this state: {why}"
    );

    // 2. Absent rerun-if-changed path that later appears as a file or folder.
    let compiled_absent = CompiledInputs {
        files: BTreeMap::from([(root.join("pkg/../future_dir"), CompiledDigest::Absent)]),
        ..Default::default()
    };
    let absent_stamps =
        extra_compiled_stamps(&compiled_absent, root, &snap.inputs, (&own, &launched))
            .expect("absent stamps");
    std::fs::create_dir(root.join("future_dir")).unwrap();
    assert!(
        verify_inputs_at(
            root,
            &absent_stamps,
            Instant::now() + Duration::from_secs(5),
            SystemTime::now()
        )
        .is_err(),
        "creating an absent watched path as a folder must invalidate the pass"
    );

    // 3. Watched file replaced by a folder.
    let watched_file = root.join("watched.txt");
    std::fs::write(&watched_file, "v1").unwrap();
    let sha_w: [u8; 32] = Sha256::digest(b"v1").into();
    let compiled_file = CompiledInputs {
        files: BTreeMap::from([(watched_file.clone(), CompiledDigest::File(sha_w))]),
        ..Default::default()
    };
    let file_stamps = extra_compiled_stamps(&compiled_file, root, &snap.inputs, (&own, &launched))
        .expect("watched file stamps");
    std::fs::remove_file(&watched_file).unwrap();
    std::fs::create_dir(&watched_file).unwrap();
    assert!(
        verify_inputs_at(
            root,
            &file_stamps,
            Instant::now() + Duration::from_secs(5),
            SystemTime::now()
        )
        .is_err(),
        "replacing a watched file with a folder must invalidate the pass"
    );

    // 4. Unkeyed rerun-if-env-changed refuses to store.
    let compiled_env = CompiledInputs {
        env_vars: ["OLDPWD".to_owned()].into(),
        ..Default::default()
    };
    let err =
        extra_compiled_stamps(&compiled_env, root, &snap.inputs, (&own, &launched)).unwrap_err();
    assert!(
        err.contains("the build reads `OLDPWD`, which the pass key leaves out"),
        "{err}"
    );
}

/// A compiler at `<folder>/bin/rustc` vouches for its own library sources and for nothing else in
/// that folder, and a file beside Cargo's output is an input like any other.
#[test]
fn only_the_compilers_own_sources_need_no_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let prefix = fastgate_base::path::canonical(dir.path()).unwrap();
    let root = prefix.join("repo");
    let ours = ["repo/generated.rs", "repo/target/schema.json", "shared.txt"];
    for name in ours.iter().chain(&["bin/rustc", "lib/rustlib/core.rs"]) {
        let path = prefix.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }
    std::fs::write(
        root.join("fastgate.toml"),
        "[target.a]\nrunner = 'command'\ncommand = ['true']\ncache-inputs = 'declared'\nreads = ['in.txt']\n",
    )
    .unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(init.success());
    let mut snap = snapshot_fixture("rustc 1.100.1", &root);
    let rustc = declared_input(&root, prefix.join("bin/rustc"), InputKind::Executable).unwrap();
    snap.inputs.include([rustc]);

    let own = BTreeMap::new();
    let digest = CompiledDigest::File(Sha256::digest(b"x").into());
    let compiled = CompiledInputs {
        files: ours
            .iter()
            .chain(&["lib/rustlib/core.rs"])
            .map(|name| (prefix.join(name), digest.clone()))
            .collect(),
        output_dirs: [root.join("target")].into(),
        ..Default::default()
    };
    let stamps = extra_compiled_stamps(&compiled, &root, &snap.inputs, (&own, &own)).unwrap();
    let stamped: Vec<_> = stamps
        .iter()
        .map(|stamp| stamp.key().0.to_owned())
        .collect();
    assert_eq!(stamped, ours.map(|name| prefix.join(name)));
}

#[cfg(all(test, unix))]
mod linked {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A link leads to what the build read, so the link counts even when the registry holds the file,
    /// and a file that the checkout's own list holds is compared when a link led to it.
    #[test]
    fn links_on_the_way_to_a_file_are_never_taken_on_trust() {
        let dir = tempfile::tempdir().unwrap();
        let base = fastgate_base::path::canonical(dir.path()).unwrap();
        let root = base.join("repo");
        for (name, text) in [
            ("home/registry/a/v.in", "3"),
            ("repo/home/registry/a/v.in", "3"),
            ("repo/one/v.in", "3"),
            ("repo/two/v.in", "4"),
            ("repo/pkg/src/lib.rs", ""),
            (
                "repo/fastgate.toml",
                "[target.a]\nrunner = 'command'\ncommand = ['true']\ncache-inputs = 'declared'\nreads = ['in.txt']\n",
            ),
        ] {
            std::fs::create_dir_all(base.join(name).parent().unwrap()).unwrap();
            std::fs::write(base.join(name), text).unwrap();
        }
        symlink(base.join("home/registry/a"), root.join("away")).unwrap();
        symlink("home/registry/a", root.join("near")).unwrap();
        symlink("two", root.join("current")).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(init.success());
        let mut snap = snapshot_fixture("rustc 1.100.1", &root);
        let listed = declared_input(&root, root.join("two/v.in"), InputKind::Content).unwrap();
        snap.inputs.include([listed]);

        let stamps = |path: &str, home: &str| {
            let compiled = CompiledInputs {
                files: BTreeMap::from([(
                    root.join(path),
                    CompiledDigest::File(Sha256::digest(b"3").into()),
                )]),
                ..Default::default()
            };
            let home = base.join(home).display().to_string();
            let own = BTreeMap::new();
            let launched = BTreeMap::from([("CARGO_HOME".to_owned(), home)]);
            extra_compiled_stamps(&compiled, &root, &snap.inputs, (&own, &launched))
        };
        let away = stamps("pkg/src/../../away/v.in", "home").unwrap_err();
        assert!(away.contains("leaves the checkout"), "{away}");
        for path in ["near/v.in", "pkg/src/../../near/v.in"] {
            let near = stamps(path, "repo/home").unwrap();
            let links: Vec<_> = near.iter().map(|stamp| stamp.key()).collect();
            assert_eq!(
                links,
                [(root.join("near").as_path(), InputKind::CompiledLink)],
                "{path}"
            );
        }
        // The build read `one`, and the link now leads to `two`.
        for path in ["current/v.in", "pkg/src/../../current/v.in"] {
            let moved = stamps(path, "home").unwrap_err();
            assert!(moved.contains("changed after the build"), "{path}: {moved}");
        }
    }
}
