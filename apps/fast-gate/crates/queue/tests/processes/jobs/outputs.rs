use super::{helper, serial};
use fast_gate_queue::jobs::lifecycle::{AdmittedJob, Verdict};
use fast_gate_queue::jobs::output::{
    GenerationId, JobOutputs, OutputCap, OutputManifest, ReaderRoom,
};
use fast_gate_queue::{Class, Ended, JobAdmission, Launch, RunId};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;
use std::time::{Duration, Instant};

const CAP: u64 = 128 << 10;

fn producer(root: &Path) -> (GenerationId, AdmittedJob) {
    std::fs::write(root.join("meminfo"), "MemAvailable: 33554432 kB\n").unwrap();
    let mut queue = helper::queue(root);
    queue.scopes = false;
    let ledger = queue
        .store
        .activate_jobs()
        .unwrap()
        .activate_outputs()
        .unwrap();
    queue.store = ledger.store().unwrap();
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let invocation = ledger
        .register_invocation(RunId::new("prepare-group").unwrap(), &checkout)
        .unwrap();
    let mut request = helper::request("prepare", "p", Class::Suite, 1);
    request.worktree = checkout;
    let remaining = RunId::new("reader").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    for id in [request.run.clone(), remaining.clone()] {
        ledger
            .register_job(id, invocation.clone(), "view".into(), deadline)
            .unwrap();
    }
    let output = ledger
        .declare_output(
            &invocation,
            OutputManifest {
                producer: request.run.clone(),
                consumers: [remaining].into(),
                logical_root: "studio".into(),
                cap: OutputCap::Disk {
                    bytes: NonZeroU64::new(CAP).unwrap(),
                    backing: root.to_path_buf(),
                },
                provider_ram: 0,
                reader: ReaderRoom {
                    threads: NonZeroU32::new(1).unwrap(),
                    memory: NonZeroU64::new(64 << 20).unwrap(),
                    locks: Default::default(),
                },
            },
        )
        .unwrap();
    let ready = ledger.ready_job(&request.run, &invocation).unwrap();
    let ticket = queue
        .submit_job_with_outputs(
            request,
            &ready,
            JobOutputs {
                produces: Some(&output),
                reads: &[],
            },
        )
        .unwrap();
    let JobAdmission::Granted(admitted) = ticket.poll().unwrap() else {
        panic!("the output fixture has enough room for the producer and its reader");
    };
    (output, admitted)
}

fn disk_fixture() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::current_dir().expect("private checkout")).expect("disk")
}

fn run_writer(root: &Path, script: &str) -> Ended {
    let (output, mut job) = producer(root);
    let writer = job.fund_output(&output).unwrap();
    let Launch::Started(child) = job
        .launch("view", &["sh".into(), "-ec".into(), script.into()], |cmd| {
            cmd.env("FG_STAGED_OUTPUT", writer.path());
        })
        .unwrap()
    else {
        panic!("the funded fixture should launch");
    };
    let ended = job.retire(*child).unwrap();
    let result = ended.finished().ended.clone();
    let complete = ended.finish(Verdict::Pass).unwrap();
    assert!(matches!(complete.result(), Some(Verdict::Unjudged(_))));
    assert!(
        writer.path().join("too-large").is_file(),
        "the output stays claimed after a stopped producer"
    );
    result
}

#[test]
fn a_measured_output_overrun_retires_a_live_producer() {
    let _one = serial();
    let dir = disk_fixture();
    let result = run_writer(
        dir.path(),
        r#"dd if=/dev/zero of="$FG_STAGED_OUTPUT/too-large" bs=256K count=1 conv=fsync status=none
           sleep 10"#,
    );
    assert!(
        matches!(result, Ended::Retired(ref why) if why.contains("beyond its")),
        "{result:?}"
    );
}

#[test]
fn the_final_output_sample_cannot_credit_a_fast_successful_writer_over_budget() {
    let _one = serial();
    let dir = disk_fixture();
    let result = run_writer(
        dir.path(),
        r#"dd if=/dev/zero of="$FG_STAGED_OUTPUT/too-large" bs=256K count=1 conv=fsync status=none"#,
    );
    assert!(
        matches!(result, Ended::Retired(ref why) if why.contains("beyond its")),
        "{result:?}"
    );
}

mod lifetime;
pub(crate) use lifetime::{abandon_output_fixture, verify_output_fixture};
