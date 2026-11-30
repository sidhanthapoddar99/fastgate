use super::*;

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_dead_producer_coordinator_leaves_a_recoverable_provider() {
    assert_abandoned_output_recovered("protecting");
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_dead_reader_coordinator_leaves_a_recoverable_provider() {
    assert_abandoned_output_recovered("published");
}

fn assert_abandoned_output_recovered(cut: &str) {
    let _one = serial();
    let dir = disk_fixture();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "processes::helper",
            "--",
            "fgq-abandon-output",
            cut,
        ])
        .arg(dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let (generation, stage): (GenerationId, PathBuf) =
        serde_json::from_slice(&fs::read(dir.path().join("generation.json")).unwrap()).unwrap();
    assert!(stage.starts_with(dir.path().join(".fastgate-outputs")));
    assert!(stage.join("studio/witness").exists());
    assert_eq!(
        fs::read_dir(stage.join(".fastgate-provider/payload"))
            .unwrap()
            .count(),
        2,
        "the abandoned mount and the mirror stage survived the child"
    );

    let queue = helper::queue(dir.path());
    let ledger = queue
        .store
        .activate_jobs()
        .unwrap()
        .activate_outputs()
        .unwrap();
    let store = ledger.store().unwrap();
    store.cleanup();
    ledger.retire_output(&generation).unwrap();
    let producer = ledger
        .job(generation.producer(), generation.invocation())
        .unwrap();
    match cut {
        "protecting" => assert!(matches!(producer.result(), Some(Verdict::Unjudged(_)))),
        "published" => assert_eq!(producer.result(), Some(&Verdict::Pass)),
        _ => unreachable!("test cut"),
    }
    assert!(!stage.exists());
    ledger.drain_invocation(generation.invocation()).unwrap();
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn an_expired_generation_frees_its_room_even_if_the_coordinator_is_live() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::with_deadline(dir.path(), Instant::now() + Duration::from_secs(6));
    let (publication, stage) = prepare(&f);
    drop(publication);
    let first = f.reader(0);
    let unrelated = RunId::new("unrelated").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    f.ledger
        .register_job(
            unrelated.clone(),
            f.invocation.clone(),
            "view".into(),
            deadline,
        )
        .unwrap();

    let mut waited = false;
    let next = f
        .queue
        .admit(f.competing_request(), Wait::Until(deadline), &mut |_| {
            waited = true
        })
        .unwrap();
    assert!(
        waited,
        "the retained debit must block this admission before expiry"
    );
    assert!(
        !stage.exists(),
        "the debit is released only once cleanup finishes"
    );
    next.release().unwrap();

    let JobAdmission::NotRun(first) = first.poll().unwrap() else {
        panic!("the exact expired ticket should receive the stored non-start");
    };
    assert!(matches!(first.result(), Some(Verdict::NotRun(_))));
    let blocked = f.ledger.job(&f.readers[1], &f.invocation).unwrap();
    assert!(matches!(blocked.result(), Some(Verdict::NotRun(_))));
    f.ledger.ready_job(&unrelated, &f.invocation).unwrap();
}

#[test]
fn an_unpublished_output_is_removed_when_its_reader_cannot_start() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::with_deadline(dir.path(), Instant::now() + Duration::from_secs(2));
    let producer = grant(f.submit(
        f.generation.producer(),
        1 << 30,
        JobOutputs {
            produces: Some(&f.generation),
            reads: &[],
        },
    ));
    let writer = producer.fund_output(&f.generation).unwrap();
    producer.finish_unstarted("fixture stopped".into()).unwrap();

    let mut waited = false;
    let next = f
        .queue
        .admit(
            f.competing_request(),
            Wait::Until(Instant::now() + Duration::from_secs(20)),
            &mut |_| waited = true,
        )
        .unwrap();
    assert!(waited);
    assert!(!writer.path().exists());
    for reader in &f.readers {
        let blocked = f.ledger.job(reader, &f.invocation).unwrap();
        assert!(matches!(blocked.result(), Some(Verdict::NotRun(_))));
    }
    next.release().unwrap();
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_successful_reader_is_unjudged_when_its_published_digest_disagrees() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (mut publication, stage) = prepare(&f);
    let claim = f.ledger.root().join("output-prepare.json");
    let producer = f.ledger.root().join("job-prepare.json");
    let mut output = evidence(&claim);
    let mut result = evidence(&producer);
    let old = output["phase"]["seal"][0].as_u64().unwrap();
    output["phase"]["seal"][0] = (old ^ 1).into();
    result["phase"]["detail"]["view"]["content"][0] = (old ^ 1).into();
    save_evidence(&claim, &output);
    save_evidence(&producer, &result);

    let (ended, done) = run_reader(
        &f,
        grant(f.reader(0)),
        &mut publication.pins,
        &publication.generation,
    );
    assert!(
        matches!(
            ended,
            Ended::Retired(ref reason) if reason.contains("shared output digest changed")
        ),
        "{ended:?}"
    );
    assert!(matches!(done.result(), Some(Verdict::Unjudged(_))));
    assert!(f.fixture.join("reader.ok").is_file());
    retire_with_unused_reader(&f, publication, &stage);
}

fn retire_with_unused_reader(f: &Shared, publication: Publication, stage: &Path) {
    let unused = f.reader(1);
    f.queue.cancel_job(unused.registration()).unwrap();
    drop(unused);
    drop(publication);
    f.ledger.retire_output(&f.generation).unwrap();
    assert!(!stage.exists());
    f.ledger.drain_invocation(&f.invocation).unwrap();
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_stale_checkout_copy_cannot_pass_without_an_output_view_receipt() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (mut publication, stage) = prepare(&f);
    fs::create_dir(f.checkout.join("studio")).unwrap();
    fs::write(f.checkout.join("studio/witness"), b"stale").unwrap();
    let cmd = [
        "sh".into(),
        "-ec".into(),
        "printf stale > expected && cmp -s expected studio/witness && touch read-stale".into(),
    ];
    let (ended, done) = run_reader_command(
        grant(f.reader(0)),
        &mut publication.pins,
        &publication.generation,
        &cmd,
        |proc| {
            proc.current_dir(&f.checkout);
        },
    );
    assert!(f.checkout.join("read-stale").is_file());
    assert!(matches!(ended, Ended::Retired(why) if why.contains("was not entered")));
    assert!(matches!(done.result(), Some(Verdict::Unjudged(_))));
    retire_with_unused_reader(&f, publication, &stage);
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_reader_cannot_pass_after_its_expected_output_claim_disappears() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (mut publication, stage) = prepare(&f);
    let path = f.ledger.root().join("output-prepare.json");
    let (ended, done) = run_reader_command(
        grant(f.reader(0)),
        &mut publication.pins,
        &publication.generation,
        &reader_argv(&f),
        |proc| {
            proc.env("FGQ_TEST_SHARED_CLAIM_TO_HIDE", &path);
        },
    );
    assert!(f.fixture.join("reader.ok").is_file());
    assert!(
        matches!(ended, Ended::Retired(why) if why.contains("required shared output claim is missing"))
    );
    assert!(matches!(done.result(), Some(Verdict::Unjudged(_))));
    fs::rename(path.with_extension("hidden"), &path).unwrap();
    retire_with_unused_reader(&f, publication, &stage);
}

fn evidence(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn save_evidence(path: &Path, evidence: &serde_json::Value) {
    assert!(matches!(
        fast_gate_home::atomic::write(path, &serde_json::to_vec(evidence).unwrap()).unwrap(),
        fast_gate_home::atomic::Written::Durable
    ));
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn equal_sized_edits_to_both_views_cannot_change_the_retired_writers_seal() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (retired, writer, registration) = produce(&f);
    let stage = writer.path().to_owned();
    let changed = vec![b'X'; DATA.len()];
    fs::write(stage.join("studio/witness"), &changed).unwrap();
    let backing = retired.output_provider_root(&writer).unwrap();
    let publication = seal_bytes(&backing, &registration, &changed);
    let source = publication
        .source
        .claim(&publication.pins, &registration)
        .unwrap();
    let fault = retired.finish_output(writer, &source).unwrap_err();
    assert!(fault.cause.contains("changed after retirement"), "{fault}");
    let settled = f
        .ledger
        .job(f.generation.producer(), &f.invocation)
        .unwrap();
    assert!(matches!(settled.result(), Some(Verdict::Unjudged(_))));
    drop(publication);
    f.ledger
        .close_invocation(
            &f.invocation,
            fast_gate_queue::jobs::invocation::Close::Stop("fixture stop".into()),
        )
        .unwrap();
    let _ = f.ledger.drain_invocation(&f.invocation);
    f.ledger.retire_output(&f.generation).unwrap();
    assert!(!stage.exists());
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn the_only_durable_pass_also_contains_the_published_view() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (publication, stage) = prepare(&f);
    let output = evidence(&f.ledger.root().join("output-prepare.json"));
    let producer = evidence(&f.ledger.root().join("job-prepare.json"));
    assert_eq!(output["phase"]["phase"], "protecting");
    assert_eq!(producer["phase"]["phase"], "published");
    assert_eq!(
        producer["phase"]["detail"]["view"]["content"],
        output["phase"]["seal"]
    );
    let first = grant(f.reader(0));
    first.finish_unstarted("fixture done".into()).unwrap();
    retire_with_unused_reader(&f, publication, &stage);
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_live_provider_that_stalls_after_entry_cannot_hold_the_retired_reader_open() {
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    let _one = serial();
    let dir = disk_fixture();
    let (provider_in, provider_signal) = std::io::pipe().unwrap();
    let mut holder = helper::Kid(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "processes::helper",
                "--",
                "fgq-abandon-output",
                "holding",
            ])
            .arg(dir.path())
            .stdin(provider_in)
            .spawn()
            .unwrap(),
    );
    let evidence = helper::await_file(dir.path(), "generation.json");
    let (generation, stage): (GenerationId, PathBuf) = serde_json::from_str(&evidence).unwrap();
    let f = Shared::reopen(dir.path(), generation);
    let (reader_in, reader_signal) = std::io::pipe().unwrap();
    let mut reader = grant(f.reader(0));
    let Launch::Started(started) = reader
        .launch("view", &reader_argv(&f), |cmd| {
            cmd.stdin(reader_in).env("FGQ_TEST_HOLD_OUTPUT_READER", "1");
        })
        .unwrap()
    else {
        panic!("the reader must start with the replying provider");
    };
    assert_eq!(helper::await_file(dir.path(), "reader.ok"), "verified");

    let pin = pidfd_open(
        Pid::from_raw(holder.0.id() as i32).unwrap(),
        PidfdFlags::empty(),
    )
    .unwrap();
    pidfd_send_signal(&pin, Signal::STOP).unwrap();
    wait_until_stopped(holder.0.id());
    drop(reader_signal);

    let retired = reader.retire(*started).unwrap();
    assert!(
        matches!(&retired.finished().ended, Ended::Retired(why) if why.contains("read deadline elapsed")),
        "{:?}",
        retired.finished().ended
    );
    let verdict = retired.finish(Verdict::Pass).unwrap();
    assert!(matches!(verdict.result(), Some(Verdict::Unjudged(_))));
    assert!(stage.join("studio/witness").is_file());
    assert!(f.ledger.root().join("output-prepare.json").is_file());
    pidfd_send_signal(&pin, Signal::CONT).unwrap();
    drop(provider_signal);
    assert_eq!(holder.code(), Some(0));
    f.queue.store.cleanup();
    f.ledger.retire_output(&f.generation).unwrap();
    assert!(!stage.exists());
}

fn wait_until_stopped(pid: u32) {
    let path = format!("/proc/{pid}/status");
    let end = Instant::now() + Duration::from_secs(1);
    loop {
        let status = fs::read_to_string(&path).unwrap();
        if status.lines().any(|line| line.starts_with("State:\tT")) {
            return;
        }
        assert!(Instant::now() < end, "the fixture provider did not stop");
        std::thread::yield_now();
    }
}
