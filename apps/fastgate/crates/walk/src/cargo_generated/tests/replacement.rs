use super::*;
use fastgate_observe::{CargoProgram, CargoProgramCall};

struct Rebuild {
    build: Build,
    calls: Vec<Question>,
    evidence: CargoReplacementEvidence,
}

impl Rebuild {
    fn new() -> Self {
        let build = Build::new();
        let temporary = build.dir.join("rmeta");
        let source = temporary.join("full.rmeta");
        let destination = build.dir.join("lib.rmeta");
        fs::write(&destination, "fresh result").unwrap();
        let retired = Root::pin(&build.target)
            .unwrap()
            .stat(destination.strip_prefix(&build.target).unwrap())
            .unwrap();
        let calls = vec![
            change(2, "mkdirat", &temporary),
            open(3, &source, "O_RDWR|O_CREAT|O_TRUNC"),
            change(4, "unlink", &destination),
            change(5, "renameat", &source),
            change(5, "renameat", &destination),
            change(6, "rmdir", &temporary),
            open(7, &destination, "O_RDONLY"),
        ];
        let evidence = CargoReplacementEvidence {
            source,
            destination,
            directory_created: (2, 101),
            created: (3, 101),
            unlinked: Some((4, 101)),
            renamed: (5, 101),
            directory_removed: (6, 101),
            retired,
            calls: vec![(7, 101)],
        };
        Self {
            build,
            calls,
            evidence,
        }
    }

    fn prove(&self, evidence: &[CargoReplacementEvidence]) -> CargoGeneratedOpens {
        let lineage = self
            .calls
            .iter()
            .filter(|call| matches!(call.pid, 101 | 102))
            .map(|call| (call.order, call.pid))
            .collect();
        let target = &self.build.target;
        let programs = self
            .calls
            .iter()
            .map(|call| CargoProgramCall {
                order: call.order,
                pid: call.pid,
                program: if call.pid == 102 {
                    CargoProgram::Cargo
                } else {
                    CargoProgram::Rustc
                },
                exec_order: 0,
                exec_pid: call.pid,
            })
            .collect();
        let log = QuestionLog::from_parts(
            target.clone(),
            target.clone(),
            self.calls.clone(),
            Vec::new(),
            0,
        )
        .with_verified_cargo_calls(lineage)
        .with_cargo_program_calls(programs);
        CargoGeneratedOpens::read_with_replacements(&log, target, evidence)
    }
}

#[test]
fn a_proved_replacement_keeps_the_temporary_creation_and_final_open() {
    let rebuild = Rebuild::new();
    assert!(!rebuild.prove(&[]).proves(&rebuild.calls[1]));
    let proof = rebuild.prove(std::slice::from_ref(&rebuild.evidence));
    assert_eq!(proof.witness(&rebuild.calls[1]), Some(None));
    assert_eq!(
        proof.witness(&rebuild.calls[6]),
        Some(Some(rebuild.evidence.retired))
    );
}

#[test]
fn a_replacement_cannot_excuse_an_old_content_open() {
    let mut rebuild = Rebuild::new();
    rebuild
        .calls
        .push(open(1, &rebuild.evidence.destination, "O_RDONLY"));
    let proof = rebuild.prove(std::slice::from_ref(&rebuild.evidence));
    assert!(!proof.proves(&rebuild.calls[1]));
}

#[test]
fn a_replacement_cannot_excuse_a_different_actor_or_retired_inode() {
    let rebuild = Rebuild::new();
    let mut another_actor = rebuild.evidence.clone();
    another_actor.renamed.1 += 1;
    assert!(!rebuild.prove(&[another_actor]).proves(&rebuild.calls[1]));
    let substituted = rebuild.build.dir.join("substituted");
    fs::write(&substituted, "fresh result").unwrap();
    fs::rename(&substituted, &rebuild.evidence.destination).unwrap();
    let proof = rebuild.prove(std::slice::from_ref(&rebuild.evidence));
    assert!(!proof.proves(&rebuild.calls[1]));
}

#[test]
fn a_replacement_preserves_the_source_of_an_atomic_overwrite() {
    let mut rebuild = Rebuild::new();
    rebuild.calls.retain(|call| call.order != 4);
    rebuild.evidence.unlinked = None;
    let proof = rebuild.prove(std::slice::from_ref(&rebuild.evidence));
    assert!(proof.proves(&rebuild.calls[1]));
}

#[test]
fn a_replacement_refuses_without_the_exact_directory_retirement() {
    let mut rebuild = Rebuild::new();
    rebuild.evidence.directory_removed.0 += 1;
    let proof = rebuild.prove(std::slice::from_ref(&rebuild.evidence));
    assert!(!proof.proves(&rebuild.calls[1]));
}

#[test]
fn a_replacement_refuses_when_its_retired_temporary_directory_reappears() {
    let rebuild = Rebuild::new();
    fs::create_dir(rebuild.evidence.source.parent().unwrap()).unwrap();
    let proof = rebuild.prove(std::slice::from_ref(&rebuild.evidence));
    assert!(!proof.proves(&rebuild.calls[1]));
}

#[test]
fn a_replacement_accepts_authenticated_old_metadata_and_cargo_fd_times_only() {
    let mut rebuild = Rebuild::new();
    let output = &rebuild.evidence.destination;
    let stat = Question {
        act: Act::Stat,
        ..change(0, "statx", output)
    };
    let readlink = Question {
        act: Act::ReadLink,
        outcome: Outcome::Error("EINVAL".into()),
        ..change(1, "readlinkat", output)
    };
    let timestamp = Question {
        base: Base::Descriptor(output.clone()),
        path: PathBuf::new(),
        pid: 102,
        ..change(8, "utimensat", output)
    };
    rebuild.calls.extend([stat, readlink, timestamp.clone()]);
    rebuild
        .evidence
        .calls
        .extend([(0, 101), (1, 101), (8, 102)]);
    assert!(
        rebuild
            .prove(std::slice::from_ref(&rebuild.evidence))
            .proves(&rebuild.calls[1])
    );

    let mut path_timestamp = timestamp.clone();
    path_timestamp.base = Base::Root;
    path_timestamp
        .path
        .clone_from(&rebuild.evidence.destination);
    *rebuild.calls.last_mut().unwrap() = path_timestamp;
    assert!(
        !rebuild
            .prove(std::slice::from_ref(&rebuild.evidence))
            .proves(&rebuild.calls[1])
    );

    *rebuild.calls.last_mut().unwrap() = Question {
        pid: 101,
        ..timestamp
    };
    rebuild.evidence.calls.retain(|&(order, _)| order != 8);
    rebuild.evidence.calls.push((8, 101));
    assert!(
        !rebuild
            .prove(std::slice::from_ref(&rebuild.evidence))
            .proves(&rebuild.calls[1])
    );
}
