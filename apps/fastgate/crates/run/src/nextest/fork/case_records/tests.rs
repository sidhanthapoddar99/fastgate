use super::*;
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

fn isolated() -> tempfile::TempDir {
    let scratch = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
    fs::create_dir_all(&scratch).unwrap();
    tempfile::tempdir_in(fs::canonicalize(scratch).unwrap()).unwrap()
}

fn id(name: &str) -> CaseId {
    CaseId(format!("fixture {name}"))
}

fn open(path: &Path, flags: &str) -> Question {
    Question {
        order: 0,
        pid: 1,
        call: "openat",
        act: Act::Open,
        base: Base::Root,
        path: path.to_owned(),
        follow: Follow::Follow,
        flags: flags.to_owned(),
        outcome: Outcome::Ok,
        kernel: Some(Kernel::Path(path.to_owned())),
    }
}

fn log(root: &Path, questions: Vec<Question>, outputs: Vec<Question>) -> QuestionLog {
    QuestionLog::from_parts(root.to_owned(), root.to_owned(), questions, outputs, 0)
}

fn record(records: &mut CaseRecords, root: &Path, name: &str, accesses: Option<QuestionLog>) {
    let mut command = Command::new("case");
    command.env("NEXTEST_TEST_NAME", name);
    records.observe(
        id(name),
        &root.join("fixture-bin"),
        super::super::collector::case_environment::capture(&command, None),
        accesses.map(|log| CaseTraceEvidence::Full(Box::new(log))),
    );
}

fn finish(records: CaseRecords, selected: &[&str], passed: &[&str]) -> Vec<CaseRecord> {
    let selected: Vec<_> = selected.iter().map(|name| id(name)).collect();
    let passed = passed.iter().map(|name| id(name)).collect();
    records.finish_by(
        &selected,
        &passed,
        SystemTime::now() + Duration::from_secs(1),
        None,
    )
}

#[test]
fn the_wire_keeps_exact_unix_paths_questions_and_launch_facts() {
    let root = isolated();
    let non_utf8 = root.path().join(OsString::from_vec(vec![b'a', 0xff, b'b']));
    let mut question = open(&non_utf8, "O_RDONLY|O_CLOEXEC");
    question.base = Base::Descriptor(non_utf8.clone());
    let log = log(root.path(), vec![question], Vec::new()).with_scratch_evidence(
        non_utf8.clone(),
        [(0, non_utf8.clone())].into(),
        [(0, 0)].into(),
    );
    let encoded = serde_json::to_vec(&log).unwrap();
    assert_eq!(
        serde_json::from_slice::<QuestionLog>(&encoded).unwrap(),
        log
    );
    let observation = Observation::from_log(&log);
    let encoded = serde_json::to_vec(&observation).unwrap();
    let decoded: Observation = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, observation);
    assert_eq!(decoded.questions[0].path, non_utf8);
    assert_eq!(decoded.questions[0].call, "openat");
    assert_eq!(decoded.questions[0].flags, "O_RDONLY|O_CLOEXEC");
}

#[test]
fn each_case_keeps_only_its_own_questions() {
    let root = isolated();
    let mut records = CaseRecords::new();
    for name in ["left", "right"] {
        let fixture = root.path().join(format!("{name}.txt"));
        let seen = log(root.path(), vec![open(&fixture, "O_RDONLY")], vec![]);
        record(&mut records, root.path(), name, Some(seen));
    }
    let records = finish(records, &["left", "right"], &["left", "right"]);
    assert_eq!(records.len(), 2);
    for record in records {
        let name = record.id.name();
        let mut command = Command::new("case");
        command.env("NEXTEST_TEST_NAME", name);
        assert_eq!(
            record.facts,
            super::super::collector::case_environment::capture(&command, None).unwrap(),
        );
        assert_eq!(record.observation.questions().len(), 1);
        assert_eq!(
            record.observation.questions()[0].path,
            root.path().join(format!("{name}.txt"))
        );
    }
}

#[test]
fn scheduler_facts_keep_provenance_and_ordinary_values_stay_private() {
    let mut case = Command::new("case");
    case.env("NEXTEST_RUN_ID", "volatile-run-1")
        .env("NEXTEST_LD_PRELOAD", "plain-example-secret");
    let facts = super::super::collector::case_environment::capture(&case, None).unwrap();
    assert!(
        facts
            .iter()
            .any(|(name, value)| { name == "NEXTEST_RUN_ID" && value == "runner-set" })
    );
    assert!(
        facts
            .iter()
            .any(|(name, value)| { name == "NEXTEST_LD_PRELOAD" && value.starts_with("sha256:") })
    );
    assert!(
        !serde_json::to_string(&facts)
            .unwrap()
            .contains("plain-example-secret")
    );
}

#[test]
fn a_complete_runtime_mutation_projection_can_clear_writes_but_never_earns_a_pass() {
    let root = isolated();
    let bin = root.path().join("fixture-bin");
    let case = id("oversized");
    let passed = BTreeSet::from([case.clone()]);
    let full_without_matching_exec =
        CaseTraceEvidence::Full(Box::new(log(root.path(), vec![], vec![])));
    assert!(runtime_trace(full_without_matching_exec, 9, &bin).is_none());
    for mutations in [vec![], vec![open(&root.path().join("peer"), "O_WRONLY")]] {
        let readonly = mutations.is_empty();
        let evidence = runtime_trace(CaseTraceEvidence::Mutations(mutations), 9, &bin);
        let mut records = CaseRecords::new();
        records.observe(case.clone(), &bin, Some(vec![]), evidence);
        assert_eq!(
            records.no_shared_writes(std::slice::from_ref(&case)),
            readonly
        );
        assert!(
            records
                .finish_by(
                    std::slice::from_ref(&case),
                    &passed,
                    SystemTime::now(),
                    None
                )
                .is_empty()
        );
    }
}

#[test]
fn a_complete_runtime_temporary_write_does_not_withhold_an_independent_peers_record() {
    let root = isolated();
    let fixture = root.path().join("fixture");
    fs::write(&fixture, b"input").unwrap();
    let temporary = root.path().join("temporary");
    let write = open(&temporary, "O_CREAT|O_WRONLY");
    let unlink = Question {
        order: 1,
        call: "unlink",
        act: Act::Change,
        ..write.clone()
    };
    let selected = [id("writer"), id("reader")];
    let mut records = CaseRecords::new();
    record(
        &mut records,
        root.path(),
        "writer",
        Some(log(root.path(), vec![write, unlink], vec![])),
    );
    assert!(!records.supports_omissions(&selected, RustCaseMode::RetiredExecutables));
    let read = log(root.path(), vec![open(&fixture, "O_RDONLY")], vec![]);
    record(&mut records, root.path(), "reader", Some(read));
    assert!(records.supports_omissions(&selected, RustCaseMode::RetiredExecutables));
    assert!(!records.supports_omissions(&selected, RustCaseMode::TracedProducer));
    let finished = finish(records, &["writer", "reader"], &["writer", "reader"]);
    assert_eq!(
        finished
            .iter()
            .map(|record| record.id.clone())
            .collect::<Vec<_>>(),
        [id("reader")]
    );
}

#[test]
fn a_subset_needs_the_exact_selected_cases_to_prove_no_shared_writes() {
    let root = isolated();
    let mut records = CaseRecords::new();
    let selected = [id("left"), id("right")];
    let read = log(
        root.path(),
        vec![open(&root.path().join("shared"), "O_RDONLY")],
        Vec::new(),
    );
    record(&mut records, root.path(), "left", Some(read.clone()));
    assert!(!records.no_shared_writes(&selected));
    record(&mut records, root.path(), "right", Some(read.clone()));
    assert!(records.no_shared_writes(&selected));
    assert!(!records.no_shared_writes(&selected[..1]));
    assert!(!records.no_shared_writes(&[id("left"), id("left")]));
    assert!(!records.no_shared_writes(&[id("left"), id("other")]));
    record(&mut records, root.path(), "right", Some(read));
    assert!(!records.no_shared_writes(&selected));
}

#[test]
fn a_subset_cannot_credit_omissions_after_a_shared_file_is_rewritten_and_restored() {
    let root = isolated();
    let shared = root.path().join("shared");
    fs::write(&shared, b"pristine").unwrap();
    let mut records = CaseRecords::new();
    let selected = [id("writer")];
    let writes = (0..2)
        .map(|order| Question {
            order,
            ..open(&shared, "O_WRONLY|O_TRUNC")
        })
        .collect();
    fs::write(&shared, b"modified").unwrap();
    fs::write(&shared, b"pristine").unwrap();
    assert_eq!(fs::read(&shared).unwrap(), b"pristine");
    let observed = log(root.path(), Vec::new(), writes);
    record(&mut records, root.path(), "writer", Some(observed));
    assert!(!records.no_shared_writes(&selected));

    let mut unknown = CaseRecords::new();
    record(&mut unknown, root.path(), "writer", None);
    assert!(!unknown.no_shared_writes(&selected));
}

#[test]
fn a_passing_shared_path_writer_cannot_be_an_omitted_case() {
    let root = isolated();
    let shared = root.path().join("shared");
    fs::write(&shared, b"generated by the writer").unwrap();
    let mut records = CaseRecords::new();
    let write = log(
        root.path(),
        vec![],
        vec![open(&shared, "O_WRONLY|O_CREAT|O_EXCL")],
    );
    let read = log(root.path(), vec![open(&shared, "O_RDONLY")], vec![]);
    record(&mut records, root.path(), "writer", Some(write));
    record(&mut records, root.path(), "reader", Some(read));
    let names = ["writer", "reader"];
    assert!(finish(records, &names, &names).is_empty());
}

#[test]
fn a_failed_peer_still_blocks_records_that_read_its_output_or_a_hard_link() {
    let root = isolated();
    let output = root.path().join("output");
    fs::write(&output, b"generated by the peer").unwrap();
    let alias = root.path().join("alias");
    fs::hard_link(&output, &alias).unwrap();
    let independent = root.path().join("private");
    fs::write(&independent, b"preexisting").unwrap();

    let mut records = CaseRecords::new();
    let writer = log(
        root.path(),
        vec![],
        vec![open(&output, "O_RDWR|O_EXCL|O_CREAT")],
    );
    record(&mut records, root.path(), "writer", Some(writer));
    for (name, file) in [
        ("reader", output),
        ("aliased_reader", alias),
        ("independent", independent),
    ] {
        let trace = log(root.path(), vec![open(&file, "O_RDONLY")], vec![]);
        record(&mut records, root.path(), name, Some(trace));
    }
    let records = finish(
        records,
        &["writer", "reader", "aliased_reader", "independent"],
        &["reader", "aliased_reader", "independent"],
    );
    assert_eq!(
        records.into_iter().map(|rec| rec.id).collect::<Vec<_>>(),
        [id("independent")]
    );
}

#[test]
fn a_stat_through_a_link_without_a_kernel_endpoint_cannot_hide_a_peer_mutation() {
    let root = isolated();
    let output = root.path().join("output");
    let alias = root.path().join("alias");
    fs::write(&output, b"generated by the peer").unwrap();
    std::os::unix::fs::symlink(&output, &alias).unwrap();
    let mut records = CaseRecords::new();
    let writer = log(
        root.path(),
        vec![],
        vec![open(&output, "O_CREAT|O_EXCL|O_RDWR")],
    );
    let stat = Question {
        call: "stat",
        act: Act::Stat,
        kernel: None,
        ..open(&alias, "")
    };
    record(&mut records, root.path(), "writer", Some(writer));
    record(
        &mut records,
        root.path(),
        "reader",
        Some(log(root.path(), vec![stat], vec![])),
    );
    assert!(finish(records, &["writer", "reader"], &["reader"]).is_empty());
}

#[test]
fn removing_and_recreating_a_name_does_not_hide_an_older_hard_link() {
    let root = isolated();
    let output = root.path().join("output");
    let alias = root.path().join("alias");
    fs::write(&output, b"generated by the peer").unwrap();
    fs::hard_link(&output, &alias).unwrap();
    fs::remove_file(&output).unwrap();
    fs::write(&output, b"a different inode").unwrap();

    let mut records = CaseRecords::new();
    let removed = Question {
        call: "unlink",
        act: Act::Change,
        follow: Follow::NoFollow,
        kernel: None,
        ..open(&output, "")
    };
    let writer = log(
        root.path(),
        vec![removed],
        vec![open(&output, "O_CREAT|O_EXCL|O_RDWR")],
    );
    let reader = log(root.path(), vec![open(&alias, "O_RDONLY")], vec![]);
    record(&mut records, root.path(), "writer", Some(writer));
    record(&mut records, root.path(), "reader", Some(reader));
    let selected = [id("writer"), id("reader")];
    let passed = BTreeSet::from([id("reader")]);
    assert!(
        records
            .finish_by(&selected, &passed, UNIX_EPOCH, None)
            .is_empty()
    );
}

#[test]
fn a_renamed_output_directory_blocks_readers_of_its_children() {
    let root = isolated();
    let made = root.path().join("made");
    let renamed = root.path().join("renamed");
    fs::create_dir(&renamed).unwrap();
    let child = renamed.join("output.txt");
    fs::write(&child, b"the earlier case wrote this").unwrap();
    let rename = [made, renamed].map(|path| Question {
        call: "renameat",
        act: Act::Change,
        flags: String::new(),
        kernel: None,
        ..open(&path, "")
    });
    let mut cases = CaseRecords::new();
    let log_write = log(root.path(), rename.to_vec(), vec![]);
    let log_read = log(root.path(), vec![open(&child, "O_RDONLY")], vec![]);
    record(&mut cases, root.path(), "writer", Some(log_write));
    record(&mut cases, root.path(), "reader", Some(log_read));
    let records = finish(cases, &["writer", "reader"], &["reader"]);
    assert!(records.is_empty());
}

#[test]
fn listing_observes_direct_entries_of_a_directory() {
    let root = isolated();
    let directory = root.path().join("out");
    fs::create_dir(&directory).unwrap();
    let output = directory.join("output");
    fs::write(&output, b"generated by the peer").unwrap();
    let mut records = CaseRecords::new();
    let writer = log(
        root.path(),
        vec![],
        vec![open(&output, "O_CREAT|O_EXCL|O_RDWR")],
    );
    record(&mut records, root.path(), "writer", Some(writer));
    for (name, path) in [
        ("parent", directory.as_path()),
        ("grandparent", root.path()),
    ] {
        let listing = Question {
            call: "getdents64",
            act: Act::List,
            kernel: None,
            ..open(path, "")
        };
        let trace = log(root.path(), vec![listing], vec![]);
        record(&mut records, root.path(), name, Some(trace));
    }
    let records = finish(
        records,
        &["writer", "parent", "grandparent"],
        &["parent", "grandparent"],
    );
    assert_eq!(
        records.into_iter().map(|rec| rec.id).collect::<Vec<_>>(),
        [id("grandparent")]
    );
}

#[test]
fn an_oversized_case_still_accounts_for_its_mutations() {
    let root = isolated();
    let output = root.path().join("output");
    fs::write(&output, b"generated by the peer").unwrap();
    let mut records = CaseRecords::new();
    let large = log(
        root.path(),
        vec![],
        vec![open(&output, "O_RDWR|O_EXCL|O_CREAT")],
    );
    records.observe(
        id("oversized"),
        &root.path().join("fixture-bin"),
        Some(vec![(
            "NEXTEST_TEST_NAME".into(),
            "x".repeat(MAX_CASE_BYTES + 1),
        )]),
        Some(CaseTraceEvidence::Full(Box::new(large))),
    );
    let reader = log(root.path(), vec![open(&output, "O_RDONLY")], vec![]);
    let fixture = root.path().join("private");
    fs::write(&fixture, b"preexisting").unwrap();
    let independent = log(root.path(), vec![open(&fixture, "O_RDONLY")], vec![]);
    record(&mut records, root.path(), "reader", Some(reader));
    record(&mut records, root.path(), "independent", Some(independent));
    let selected = ["oversized", "reader", "independent"];
    let records = finish(records, &selected, &selected);
    assert_eq!(
        records.into_iter().map(|rec| rec.id).collect::<Vec<_>>(),
        [id("independent")]
    );
}

#[test]
fn an_unavailable_peer_does_not_credit_an_unproved_file_as_preexisting() {
    let root = isolated();
    let path = root.path().join("generated");
    fs::write(&path, b"new during the run").unwrap();
    let mut records = CaseRecords::new();
    record(&mut records, root.path(), "peer", None);
    record(
        &mut records,
        root.path(),
        "reader",
        Some(log(root.path(), vec![open(&path, "O_RDONLY")], vec![])),
    );
    let selected = [id("peer"), id("reader")];
    let passed = selected.iter().cloned().collect();
    assert!(
        records
            .finish_by(&selected, &passed, UNIX_EPOCH, None)
            .is_empty()
    );
}

#[test]
fn incomplete_or_duplicate_case_identity_never_supplies_a_pass() {
    let root = isolated();
    let mut records = CaseRecords::new();
    for _ in 0..2 {
        record(
            &mut records,
            root.path(),
            "repeat",
            Some(log(root.path(), vec![], vec![])),
        );
    }
    record(&mut records, root.path(), "capped", None);
    record(
        &mut records,
        root.path(),
        "unique",
        Some(log(root.path(), vec![], vec![])),
    );
    let selected = ["repeat", "capped", "unique"];
    let records = finish(records, &selected, &selected);
    assert_eq!(
        records.into_iter().map(|rec| rec.id).collect::<Vec<_>>(),
        [id("unique")]
    );
}
