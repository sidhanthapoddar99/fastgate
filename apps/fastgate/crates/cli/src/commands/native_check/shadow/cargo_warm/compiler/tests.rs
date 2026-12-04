use super::*;
use fastgate_observe::{Base, Follow, Outcome};
use serde_json::json;
use std::fs;

#[test]
fn a_rebuilt_compiler_must_read_every_dep_info_source() {
    let fixture = Fixture::new();
    let inventory = fixture.inventory(false);
    let root = Root::pin(&fixture.target).unwrap();
    let incomplete = fixture.log(false, CargoProgram::ClippyDriver);
    assert!(
        Compiled::prove(
            &inventory.artifacts[0],
            &inventory,
            &Calls::of(&incomplete),
            &root
        )
        .is_err()
    );
    let complete = fixture.log(true, CargoProgram::ClippyDriver);
    if let Err(why) = Compiled::prove(
        &inventory.artifacts[0],
        &inventory,
        &Calls::of(&complete),
        &root,
    ) {
        panic!("{why}");
    }
}

#[test]
fn a_reused_unit_or_a_noncompiler_cannot_establish_a_rebuild() {
    let fixture = Fixture::new();
    let root = Root::pin(&fixture.target).unwrap();
    let reused = fixture.inventory(true);
    let real = fixture.log(true, CargoProgram::ClippyDriver);
    assert!(Compiled::prove(&reused.artifacts[0], &reused, &Calls::of(&real), &root).is_err());
    let rebuilt = fixture.inventory(false);
    let cargo = fixture.log(true, CargoProgram::Cargo);
    assert!(Compiled::prove(&rebuilt.artifacts[0], &rebuilt, &Calls::of(&cargo), &root).is_err());
}

#[test]
fn only_an_output_reported_by_one_rebuilt_unit_can_use_replacement() {
    let fixture = Fixture::new();
    let mut inventory = fixture.inventory(false);
    assert!(unique_rebuild(&inventory, &fixture.artifact).is_some());
    assert!(unique_rebuild(&inventory, &fixture.sidecar).is_none());
    inventory
        .artifacts
        .push(fixture.inventory(true).artifacts.remove(0));
    assert!(unique_rebuild(&inventory, &fixture.artifact).is_none());
    assert!(unique_rebuild(&fixture.inventory(true), &fixture.artifact).is_none());
}

#[test]
fn new_sidecars_and_fingerprints_need_one_exact_rebuilt_owner() {
    let fixture = Fixture::new();
    let mut inventory = fixture.inventory(false);
    let fingerprint = fixture
        .target
        .join("debug/build/demo/0123456789abcdef/fingerprint/output-lib-demo");
    let other = fixture
        .target
        .join("debug/build/demo/1123456789abcdef/out/demo-1123456789abcdef.d");
    assert!(unique_sidecar_rebuild(&inventory, &fixture.sidecar).is_some());
    assert!(unique_sidecar_rebuild(&inventory, &other).is_none());
    assert!(unique_fingerprint_rebuild(&inventory, &fingerprint).is_some());
    assert!(unique_fingerprint_rebuild(&fixture.inventory(true), &fingerprint).is_none());
    inventory
        .artifacts
        .push(fixture.inventory(true).artifacts.remove(0));
    assert!(unique_sidecar_rebuild(&inventory, &fixture.sidecar).is_none());
    assert!(unique_fingerprint_rebuild(&inventory, &fingerprint).is_none());
}

#[test]
fn a_mixed_cargo_report_cannot_waive_another_units_output() {
    let fixture = Fixture::new();
    let mut mixed = fixture.inventory(false);
    let wrong_output = fixture
        .artifact
        .with_file_name("libother-1123456789abcdef.rmeta");
    let wrong_sidecar = sidecar(&wrong_output).unwrap();
    mixed.artifacts[0].outputs.push(wrong_output.clone());

    assert!(unique_rebuild(&mixed, &fixture.artifact).is_some());
    assert!(unique_rebuild(&mixed, &wrong_output).is_none());
    assert!(unique_sidecar_rebuild(&mixed, &wrong_sidecar).is_none());
}

#[test]
fn a_workspace_with_proc_macro_code_cannot_waive_old_output_probes() {
    let fixture = Fixture::new();
    let mut inventory = fixture.inventory(false);
    let mut proc_macro = fixture.inventory(true).artifacts.remove(0);
    proc_macro.target.kind = vec!["proc-macro".into()];
    proc_macro.outputs = vec![fixture.target.join("libmacro.so")];
    inventory.artifacts.push(proc_macro);
    assert!(unique_rebuild(&inventory, &fixture.artifact).is_none());
}

#[test]
fn the_same_artifact_tuple_cannot_serve_a_different_clippy_recipe() {
    let fixture = Fixture::new();
    let inventory = fixture.inventory(false);
    let artifact = &inventory.artifacts[0];
    let key = |invocation: &[u8]| {
        super::super::units::weak(
            fastgate_tree::Digest::of(invocation),
            artifact,
            &fixture.target,
            &BTreeMap::new(),
        )
        .unwrap()
    };
    assert_ne!(key(b"clippy --all-targets"), key(b"clippy --lib"));
}

struct Fixture {
    _dir: tempfile::TempDir,
    checkout: PathBuf,
    main: PathBuf,
    module: PathBuf,
    target: PathBuf,
    artifact: PathBuf,
    sidecar: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let runtime = std::env::var_os("FG_TEST_RUNTIME").unwrap();
        fs::create_dir_all(&runtime).unwrap();
        let dir = tempfile::tempdir_in(runtime).unwrap();
        let base = dir.path().canonicalize().unwrap();
        let checkout = base.join("checkout");
        let target = base.join("target");
        let out = target.join("debug/build/demo/0123456789abcdef/out");
        fs::create_dir_all(&out).unwrap();
        fs::create_dir(&checkout).unwrap();
        let main = checkout.join("lib.rs");
        let module = checkout.join("module.rs");
        let artifact = out.join("libdemo-0123456789abcdef.rmeta");
        let sidecar = out.join("demo-0123456789abcdef.d");
        for file in [&main, &module, &artifact] {
            fs::write(file, b"test contents").unwrap();
        }
        fs::write(&sidecar, "libdemo: lib.rs module.rs\n").unwrap();
        Self {
            _dir: dir,
            checkout,
            main,
            module,
            target,
            artifact,
            sidecar,
        }
    }

    fn inventory(&self, fresh: bool) -> CargoInventory {
        let artifact = serde_json::from_value(json!({
            "package_id": format!("path+file://{}#demo@0.1.0", self.checkout.display()),
            "manifest_path": self.checkout.join("Cargo.toml"),
            "target": { "name": "demo", "kind": ["lib"], "crate_types": ["lib"],
                        "src_path": self.main, "edition": "2024",
                        "doc": true, "doctest": true, "test": true },
            "profile": { "opt_level": "0", "debuginfo": 0, "debug_assertions": true,
                         "overflow_checks": true, "test": false },
            "features": [], "filenames": [self.artifact], "executable": null, "fresh": fresh,
        }))
        .unwrap();
        CargoInventory {
            workspace: self.checkout.clone(),
            target_dir: self.target.clone(),
            artifacts: vec![artifact],
            build_scripts: vec![],
        }
    }

    fn log(&self, reads_module: bool, program: CargoProgram) -> QuestionLog {
        let mut questions = vec![open(1, &self.main, "O_RDONLY|O_CLOEXEC")];
        if reads_module {
            questions.push(open(2, &self.module, "O_RDONLY|O_CLOEXEC"));
        }
        questions.push(open(3, &self.sidecar, "O_WRONLY|O_TRUNC|O_CREAT"));
        questions.push(open(4, &self.artifact, "O_WRONLY|O_TRUNC|O_CREAT"));
        let verified = questions.iter().map(|q| (q.order, q.pid)).collect();
        let programs = questions
            .iter()
            .map(|q| CargoProgramCall {
                order: q.order,
                pid: q.pid,
                program,
                exec_order: 0,
                exec_pid: q.pid,
            })
            .collect();
        QuestionLog::from_parts(
            self.checkout.clone(),
            self.checkout.clone(),
            questions,
            vec![],
            0,
        )
        .with_verified_cargo_calls(verified)
        .with_cargo_program_calls(programs)
    }
}

fn open(order: u64, path: &Path, flags: &str) -> Question {
    Question {
        order,
        pid: 19,
        call: "openat",
        act: Act::Open,
        base: Base::Root,
        path: path.to_owned(),
        follow: Follow::Follow,
        flags: flags.into(),
        outcome: Outcome::Ok,
        kernel: Some(Kernel::Path(path.to_owned())),
    }
}
