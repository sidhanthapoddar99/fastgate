use super::*;

#[test]
fn unanchored_output_backing_must_be_empty() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let fd = fs::open(path, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
    assert!(require_empty(&fd).is_ok());
    std::fs::write(path.join("old-output"), b"B").unwrap();
    assert_eq!(require_empty(&fd), Err(Errno::EXIST));
}

use crate::lanes::mirror::tests::fixture;
use crate::lanes::{CargoAnchor, Mirror, MountIntent, Snapshot, Source, SourceIntent};
use std::ffi::{OsStr, OsString};
use std::fs::{File, FileTimes};
use std::num::NonZeroU64;
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires an approved unprivileged FUSE mount"]
fn external_cargo_source_cannot_certify_a_warm_handoff() {
    let (temp, _, mut pins, owner) = fixture();
    let parent = File::open(temp.path()).unwrap();
    let dependency = external_dependency(temp.path());
    let generation = pins.begin_write(owner.clone()).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &owner),
        &parent,
        OsStr::new("stage"),
    )
    .unwrap();
    let manifest = format!(
        "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n[dependencies]\next={{path='{}'}}\n",
        dependency.parent().unwrap().parent().unwrap().display()
    );
    let source = Snapshot::new([
        file("Cargo.toml", manifest.as_bytes()),
        file(
            "Cargo.lock",
            b"version = 4\n[[package]]\nname='app'\nversion='0.1.0'\ndependencies=['ext']\n[[package]]\nname='ext'\nversion='0.1.0'\n",
        ),
        file("src/lib.rs", b"#[test] fn uses_external_input() { assert_eq!(ext::VALUE, 1); }"),
    ])
    .unwrap();
    mirror.prepare(&generation, &source).unwrap();
    let digest = source.manifest().digest();
    pins.expect_source(
        &generation,
        &owner,
        SourceIntent {
            manifest: digest,
            policy: [1; 32],
            logical_root: "/source".into(),
        },
    )
    .unwrap();
    let plan = MountIntent::plan(temp.path()).unwrap();
    let mut publication = mirror
        .publish(
            &mut pins,
            (&generation, &owner),
            &plan,
            Path::new("/source"),
            [1; 32],
            NonZeroU64::new(4096).unwrap(),
        )
        .unwrap();
    let grant = publication.claim(&pins, &owner).unwrap();
    let invocation = offline_cargo(temp.path(), plan.path());
    assert!(invocation.verify_source_paths(&grant).is_ok());
    let roots = invocation
        .route
        .open()
        .unwrap()
        .map(|(_, identity)| identity);
    let native = Path::new(&invocation.argv[0]);
    let result = Command::new(native)
        .args(&invocation.argv[1..])
        .current_dir(&invocation.cwd)
        .env_clear()
        .env("CARGO_HOME", temp.path().join("cargo-home"))
        .env("RUSTC", native.with_file_name("rustc"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("uses_external_input ... ok"));
    let finished = Finished {
        ended: Ended::Exited(result.status),
        wall_ms: 0,
        payload_timing: None,
        measured: None,
        left: 0,
        warnings: Vec::new(),
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        payload_status: None,
        kernel_memory_peak: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
    };
    let outcome = invocation.unconfined_execution(&generation, owner.clone(), &grant, roots);
    assert!(outcome.verify_roots());
    assert_eq!(outcome.source, digest);
    assert!(outcome.certify(&finished).is_none());
    let stamp = std::fs::metadata(&dependency).unwrap().modified().unwrap();
    std::fs::write(&dependency, b"pub const VALUE: usize = 2;").unwrap();
    File::options()
        .write(true)
        .open(&dependency)
        .unwrap()
        .set_times(FileTimes::new().set_modified(stamp))
        .unwrap();
    assert_eq!(
        std::fs::metadata(&dependency).unwrap().modified().unwrap(),
        stamp
    );
    assert_eq!(grant.manifest_digest(), digest);
    drop(grant);
    pins.publish(&generation, &owner, []).unwrap();
    publication.retire(&mut pins).unwrap();
    assert!(
        CargoAnchor::capture(&pins, &generation, Instant::now() + Duration::from_secs(1)).is_err()
    );
}

fn file<'a>(name: &str, bytes: &'a [u8]) -> (std::path::PathBuf, Source<'a>) {
    (
        name.into(),
        Source::File {
            bytes,
            executable: false,
        },
    )
}

fn external_dependency(root: &Path) -> std::path::PathBuf {
    let package = root.join("external");
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(
        package.join("Cargo.toml"),
        "[package]\nname='ext'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    let path = package.join("src/lib.rs");
    std::fs::write(&path, "pub const VALUE: usize = 1;").unwrap();
    path
}

fn offline_cargo(root: &Path, source: &Path) -> ManagedCargo {
    let cargo = Path::new(env!("CARGO")).canonicalize().unwrap();
    let target = root.join("target");
    let build = root.join("build");
    std::fs::create_dir(&target).unwrap();
    std::fs::create_dir(&build).unwrap();
    let arguments = [
        cargo.into_os_string(),
        OsString::from("test"),
        "--locked".into(),
        "--offline".into(),
        "--lib".into(),
        "--target-dir".into(),
        target.into_os_string(),
        "--config".into(),
        format!("build.build-dir={build:?}").into(),
    ];
    ManagedCargo::from_argv(arguments.into(), source.into()).unwrap()
}
