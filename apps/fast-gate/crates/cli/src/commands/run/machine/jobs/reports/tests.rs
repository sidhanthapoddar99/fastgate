use super::*;
use std::io::Write;

#[test]
fn a_single_text_target_cannot_pass_with_another_jobs_receipt() {
    let mut doc = passing_document();
    doc["run_id"] = json!("another-job");
    assert_refused(doc, false);
}

#[test]
fn a_single_json_target_cannot_pass_with_a_mismatched_row_or_count() {
    let mut foreign = passing_document();
    foreign["targets"][0]["name"] = json!("another-target");
    assert_refused(foreign, true);

    let mut counts = passing_document();
    counts["targets"][0]["cases"]["selected"] = json!(2);
    assert_refused(counts, true);
}

#[test]
fn exceeding_the_combined_budget_keeps_settled_rows_and_names_the_remainder() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = fast_gate_config::load(&fast_gate_config::load::LoadOptions::files_only(
        fast_gate_config::load::Find::File(make_config(dir.path())),
    ))
    .unwrap();
    let project = fast_gate_home::ProjectId::explicit("budget-test").unwrap();
    let picked = super::super::Picked {
        targets: vec!["first".into(), "second".into(), "third".into()],
        header: "three named targets".into(),
        left_out: vec![],
        selection: None,
        base: None,
    };
    let work = Work {
        loaded: &loaded,
        project: &project,
        picked: &picked,
        filter: None,
        run_id: "coordinator",
        fail_fast: true,
        quiet: false,
        max_output: 30,
        prepare_audit: false,
        rerun: "fast-gate run",
        result_reuse: false,
        matches: None,
    };
    let root = clap::Command::new("fast-gate");
    let ctx = Ctx {
        root: &root,
        path: vec!["run".into()],
        run_worker: None,
        json: true,
    };
    let outcome = assemble(
        &ctx,
        &work,
        dir.path(),
        vec![],
        || false,
        |target| {
            assert_ne!(target, "third", "the overflow stops further dispatch");
            Ok(LeafOutcome::Report(large_leaf(target)))
        },
    )
    .expect("the earlier result is still reportable");
    let Delivery::Incomplete(outcome) = outcome else {
        panic!("the combined budget was exceeded");
    };
    let printed = emit::result(true, "run", Ok(outcome));
    let doc: Value = serde_json::from_str(&printed.stdout).unwrap();
    assert_eq!(printed.exit, 3);
    assert!(printed.stdout.len() < JOB_REPORT_LIMIT);
    assert!(printed.stdout.contains("combined report memory limit"));
    assert_eq!(doc["targets"].as_array().unwrap().len(), 1);
    assert_eq!(doc["targets"][0]["name"], "first");
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(doc["next"][0], "fast-gate run second third");
}

fn make_config(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("fast-gate.toml");
    std::fs::write(
        &path,
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .unwrap();
    path
}

fn large_leaf(target: &str) -> Packet {
    let mut doc = passing_document();
    doc["targets"][0]["name"] = json!(target);
    doc["width"] = json!(1);
    doc["machine"] = json!({"load_max": 0.0, "over_full": false});
    let worker = JobPacket {
        evidence: None,
        document: doc,
        text: "x".repeat(JOB_REPORT_LIMIT / 2),
        diagnostics: String::new(),
    };
    let mut file =
        File::from(rustix::fs::memfd_create(c"leaf", rustix::fs::MemfdFlags::CLOEXEC).unwrap());
    serde_json::to_writer(&mut file, &worker).unwrap();
    Packet::read(file, &RunId::new("job").unwrap(), target, 0, vec![], None)
        .expect("each leaf's packet fits separately")
}

fn passing_document() -> Value {
    let counts = json!({
        "selected": 1, "passed": 1, "failed": 0, "not_run": 0, "unjudged": 0, "skipped": 0,
    });
    json!({
        "command": "run", "ok": true, "exit_code": 0, "run_id": "job",
        "targets": [{"name": "target", "status": "passed", "cases": counts}],
        "cases": counts,
        "failures": [],
        "diagnostics": [],
    })
}

fn assert_refused(document: Value, json: bool) {
    let mut file = tempfile::tempfile().unwrap();
    let worker = JobPacket {
        evidence: None,
        document,
        text: "summary: passed\n".into(),
        diagnostics: String::new(),
    };
    file.write_all(&serde_json::to_vec(&worker).unwrap())
        .unwrap();
    let checked = Packet::read(file, &RunId::new("job").unwrap(), "target", 0, vec![], None);
    assert!(matches!(verdict(&checked), Verdict::Unjudged(_)));
    let result = checked.and_then(|report| report.render(json));
    assert!(matches!(result, Err(refusal) if refusal.exit_code() == 3));
}
