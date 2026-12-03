use crate::walk::{asked, fixture};
use fastgate_observe::{Act, QuestionLog, Trace};
use fastgate_process::{ClosedPrefix, process::scope::start_recorded_prefix};
use fastgate_tree::{Ask, Root};
use fastgate_walk::{Certified, Roots, walk};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const RUNS: usize = 10;
const FINALIZATION_DEADLINE: Duration = Duration::from_secs(30);

fn record(checkout: &Path, marker: &Path) -> QuestionLog {
    let ClosedPrefix { argv, launch } =
        start_recorded_prefix(None, marker, &[], true).expect("prepare a closed launch");
    let trace = Trace::narrow(checkout.to_owned(), checkout.to_owned(), launch)
        .expect("start the supported strace recorder");
    let mut child = Command::new("/usr/bin/timeout")
        .args(["--kill-after=2s", "30s"])
        .args(argv)
        .args(trace.prefix())
        .args([
            "/bin/dash",
            "-c",
            r#"IFS= read -r line < file && printf '%s\n' "$line""#,
        ])
        .current_dir(checkout)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the traced command");
    child.stdin.take().unwrap().write_all(b"start\n").unwrap();
    let output = child.wait_with_output().expect("reap the command");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"observed fixture\n");
    trace
        .finish_narrow(output.status.code(), Instant::now() + FINALIZATION_DEADLINE)
        .expect("a complete log after retirement")
}

#[test]
fn ten_closed_narrow_traces_build_the_same_shape() {
    let fixture = fixture();
    let checkout = fixture.path().join("checkout");
    fs::create_dir(&checkout).unwrap();
    fs::write(checkout.join("file"), b"observed fixture\n").unwrap();
    let roots = Roots::new(&checkout).unwrap();
    let start = Instant::now();
    let mut counts = Vec::with_capacity(RUNS);
    let mut baseline = None;
    for run in 0..RUNS {
        let log = record(&checkout, &fixture.path().join(format!("ready-{run}")));
        assert!(
            log.questions().iter().any(|question| {
                question.act == Act::Open && question.path == Path::new("file")
            })
        );
        counts.push(log.questions().len());
        let walked = walk(std::slice::from_ref(&log), &roots, Certified::default())
            .unwrap_or_else(|why| panic!("narrow trace {run}: {why}; {:#?}", log.questions()));
        let shape = walked.shape();
        asked(shape, Root::Checkout, b"file", Ask::READ);
        assert_eq!(
            baseline.get_or_insert_with(|| shape.clone()),
            shape,
            "run {run}"
        );
    }
    println!(
        "{RUNS} closed traces in {:?}, question counts {counts:?}, {:?}",
        start.elapsed(),
        baseline.unwrap()
    );
}
