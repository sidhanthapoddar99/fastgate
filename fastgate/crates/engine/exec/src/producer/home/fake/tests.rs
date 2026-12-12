//! A fake home starts, places, kills and retires real producers in the order of the platform it
//! imitates, reports what that platform measures, and lets each fault reach its producers. Each
//! test runs once per selection, in a fresh process of this test binary, because a fake run unit
//! makes the process a subreaper and an unknown retirement blocks every later start.

use super::super::super::{
    Check, Cpu, Ending, Exited, Gate, Placement, Producer, Sharing, Spec, confirm_started,
};
use super::super::Home;
use super::{FAKE_CPU_USEC, FAKE_PEAK, placement_of};
use crate::capabilities::{Measure, Probed};
use crate::isolation::fake::log::{Call, calls};
use crate::isolation::fake::{Driver, Profile, scan};
use crate::isolation::spec::UnitSpec;
use crate::isolation::{Backend, Unit};
use crate::process::Retire;
use crate::process::owned::{self, WorkPhase};
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Names the fake a child process of this test binary runs a test against.
const CHILD_ENV: &str = "FG_TEST_FAKE_HOME";
/// How long a tree may outlive its leader in these tests.
const GRACE: Duration = Duration::from_millis(500);

/// Runs test `name` once for each selection, each in a fresh process of this binary.
fn each(name: &str, selections: &[&str]) {
    for selection in selections {
        let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
        command
            .args(["--exact", name, "--nocapture", "--test-threads", "1"])
            .env(CHILD_ENV, selection)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = fastgate_base::reaper::spawn(&mut command)
            .expect("the child test starts")
            .wait_with_output()
            .expect("the child test ends");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{name} under {selection}: {}\n{stdout}{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Every profile, with no fault.
const PROFILES: [&str; 4] = [
    "fake:linux-systemd",
    "fake:linux-group",
    "fake:windows",
    "fake:macos",
];

/// The fake this child runs against, or `None` in the parent.
fn selected() -> Option<Driver> {
    let selection = std::env::var(CHILD_ENV).ok()?;
    Some(Driver::parse(&selection).expect("a valid selection"))
}

/// A child's fixture: a run unit of `driver` with its scratch owned, and target 0's home in it.
struct Fixture {
    home: Home,
    _run: Unit,
    folder: tempfile::TempDir,
}

fn fixture(driver: &Driver) -> Fixture {
    let folder = tempfile::tempdir().expect("a folder");
    owned::own_scratch(folder.path());
    let spec = UnitSpec::run(
        &format!("fake-home-{}", std::process::id()),
        Instant::now() + Duration::from_secs(20),
    );
    let spec = match driver.profile() {
        Profile::LinuxGroup => spec.swap_inherited(),
        _ => spec,
    };
    let run = Backend::Fake(driver.clone())
        .create(None, &spec, &|_| Ok(()))
        .unwrap_or_else(|fault| panic!("the run unit: {}", fault.why()));
    let home = Home::target(Some(&run), 0, None, GRACE).expect("a fake run gives a fake home");
    Fixture {
        home,
        _run: run,
        folder,
    }
}

impl Fixture {
    fn unit(&self) -> u64 {
        match &self.home.os {
            super::super::HomeOs::Fake(fake) => fake.unit_id(),
            super::super::HomeOs::Linux(_) => panic!("a fake run gave a Linux home"),
        }
    }

    fn marker(&self) -> std::path::PathBuf {
        self.folder.path().join("marker")
    }

    /// Starts `script` under `sh -c`, with `check` as the queue's check when given.
    fn start(&self, script: &str, check: Option<&Check<'_>>) -> fastgate_diag::Result<Producer> {
        let argv = ["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()];
        let spec = Spec {
            argv: &argv,
            env: Vec::new(),
            unexported: &[],
            removed: &[],
            isolated: false,
            cwd: self.folder.path(),
            marker: self.marker(),
        };
        let mut placed = |_pid: u32| Ok(());
        let mut gate = Gate {
            deadline: Some(Instant::now() + Duration::from_secs(20)),
            check,
            placed: &mut placed,
        };
        self.home.start(&spec, &mut gate)
    }
}

/// Reads a producer's output to its end and waits for its leader.
fn drain(mut producer: Producer) -> (String, Ending, Exited) {
    let mut out = String::new();
    if let Some(mut stream) = producer.out.take() {
        stream.read_to_string(&mut out).expect("the output reads");
    }
    if let Some(mut stream) = producer.err.take() {
        let _ = stream.read_to_end(&mut Vec::new());
    }
    let ending = producer.leader.wait_ended().expect("the leader ends");
    (out, ending, Exited(producer.leader))
}

/// A queue check that notes each phase it was asked about, and grants each one.
fn noting(
    phases: &'static Mutex<Vec<WorkPhase>>,
) -> impl Fn(
    WorkPhase,
    Option<Instant>,
    &mut dyn FnMut() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()>
+ Send
+ Sync {
    move |phase, _, authorize| {
        phases.lock().expect("phases").push(phase);
        authorize()
    }
}

/// The producer calls of unit `id`, in order, without the unit's own making and stopping.
fn producer_calls(id: u64) -> Vec<Call> {
    calls(id)
        .into_iter()
        .filter(|call| {
            matches!(
                call,
                Call::ProducerStart(_) | Call::Authorize(_) | Call::Release(_)
            )
        })
        .collect()
}

#[test]
fn each_profile_starts_a_producer_in_the_order_its_platform_places_one() {
    let name = "producer::home::fake::tests::each_profile_starts_a_producer_in_the_order_its_platform_places_one";
    let Some(driver) = selected() else {
        return each(name, &PROFILES);
    };
    static PHASES: Mutex<Vec<WorkPhase>> = Mutex::new(Vec::new());
    let fixture = fixture(&driver);
    let check = noting(&PHASES);
    let producer = fixture
        .start("echo ran", Some(&check as &Check<'_>))
        .expect("it starts");
    let (out, ending, exited) = drain(producer);
    assert_eq!(out, "ran\n");
    assert_eq!(ending, Ending::Exited(0));
    let placement = fixture.home.placement();
    confirm_started(placement, &fixture.marker(), false).expect("the producer is shown placed");
    assert_eq!(
        *PHASES.lock().expect("phases"),
        [WorkPhase::Preflight, WorkPhase::Handoff]
    );
    let id = fixture.unit();
    let expected = match placement {
        // Creation places the producer at once, so nothing may exist before the handoff.
        Placement::Atomic => [
            Call::Authorize(id),
            Call::ProducerStart(id),
            Call::Release(id),
        ],
        // The producer waits placed, behind its gate or suspended, until the handoff.
        Placement::Marker | Placement::Suspended => [
            Call::ProducerStart(id),
            Call::Authorize(id),
            Call::Release(id),
        ],
    };
    assert_eq!(producer_calls(id), expected);
    let retired = fixture.home.retire(vec![exited], Sharing::Exclusive);
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    assert_eq!(retired.fault, None);
    assert!(calls(id).contains(&Call::Retire(id)));
}

#[test]
fn under_macos_a_refused_handoff_starts_nothing() {
    let name = "producer::home::fake::tests::under_macos_a_refused_handoff_starts_nothing";
    let Some(driver) = selected() else {
        return each(name, &["fake:macos"]);
    };
    let fixture = fixture(&driver);
    let refuse = |phase: WorkPhase,
                  _: Option<Instant>,
                  _: &mut dyn FnMut() -> fastgate_diag::Result<()>|
     -> fastgate_diag::Result<()> {
        match phase {
            WorkPhase::Preflight => Ok(()),
            WorkPhase::Handoff => Err(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::run::CANNOT_START,
                "the share was revoked",
            )
            .boxed()),
        }
    };
    let refused = fixture.start("echo ran", Some(&refuse as &Check<'_>));
    assert!(
        refused.is_err(),
        "a refused handoff must not start a producer"
    );
    let id = fixture.unit();
    assert_eq!(producer_calls(id), [], "nothing was made or authorized");
    assert!(
        scan::members(id).expect("the census reads").is_empty(),
        "the unit holds no process"
    );
    assert!(owned::children().is_empty(), "no child was started");
    static PHASES: Mutex<Vec<WorkPhase>> = Mutex::new(Vec::new());
    let check = noting(&PHASES);
    let (_, ending, exited) = drain(
        fixture
            .start("true", Some(&check as &Check<'_>))
            .expect("it starts"),
    );
    assert_eq!(ending, Ending::Exited(0));
    let order = producer_calls(id);
    let at = |call: Call| order.iter().position(|seen| *seen == call);
    assert!(
        at(Call::Authorize(id)) < at(Call::ProducerStart(id)),
        "authorize precedes the start: {order:?}"
    );
    fixture.home.retire(vec![exited], Sharing::Exclusive);
}

/// Ties each fake to the platform it imitates: its producers are placed the way that platform's
/// home places them, and it reports exactly the measures that platform declares.
#[test]
fn each_fake_places_and_measures_as_its_platform_declares() {
    let name =
        "producer::home::fake::tests::each_fake_places_and_measures_as_its_platform_declares";
    let Some(driver) = selected() else {
        return each(name, &PROFILES);
    };
    let fixture = fixture(&driver);
    let profile = driver.profile();
    let declared = driver.declared();
    assert_eq!(fixture.home.placement(), placement_of(profile));
    let real = match profile.kind() {
        crate::capabilities::Kind::Systemd | crate::capabilities::Kind::Group => {
            super::super::linux::LinuxHome::new(None, GRACE).placement()
        }
        crate::capabilities::Kind::Job => Placement::Suspended,
        crate::capabilities::Kind::Darwin => Placement::Atomic,
    };
    assert_eq!(fixture.home.placement(), real, "{}", profile.name());
    let sample = fixture.home.sample();
    let peak = (declared.peak.0 != Measure::Absent).then_some(FAKE_PEAK);
    assert_eq!(sample.peak_bytes, peak, "{}", profile.name());
    let writes = matches!(
        declared.writes,
        Probed::Known(Measure::Exact | Measure::LowerBound)
    );
    assert_eq!(sample.writes.is_some(), writes, "{}", profile.name());
    let cpu = match declared.cpu_time {
        Measure::Absent => Cpu::Unknown,
        Measure::Exact | Measure::LowerBound => Cpu::Usec(FAKE_CPU_USEC),
    };
    assert_eq!(fixture.home.cpu(), cpu, "{}", profile.name());
}

#[test]
fn a_kill_at_the_cap_reaches_the_producer() {
    let name = "producer::home::fake::tests::a_kill_at_the_cap_reaches_the_producer";
    let Some(driver) = selected() else {
        return each(
            name,
            &["fake:linux-systemd,cap-kill", "fake:macos,policed-over"],
        );
    };
    let fixture = fixture(&driver);
    let (_, ending, exited) = drain(fixture.start("sleep 5", None).expect("it starts"));
    assert_eq!(ending, Ending::Signaled(9), "the cap killed the producer");
    let retired = fixture.home.retire(vec![exited], Sharing::Exclusive);
    assert_ne!(retired.retire, Retire::Unknown, "{:?}", retired.fault);
}

#[test]
fn a_kill_from_the_home_ends_a_running_producer() {
    let name = "producer::home::fake::tests::a_kill_from_the_home_ends_a_running_producer";
    let Some(driver) = selected() else {
        return each(name, &PROFILES);
    };
    let fixture = fixture(&driver);
    let producer = fixture
        .start("echo up; exec sleep 30", None)
        .expect("it starts");
    let id = fixture.unit();
    let end = Instant::now() + Duration::from_secs(10);
    while scan::members(id).expect("the census reads").is_empty() {
        assert!(Instant::now() < end, "the producer never ran");
        std::thread::sleep(Duration::from_millis(10));
    }
    fixture.home.kill().expect("the kill is sent");
    let (_, ending, exited) = drain(producer);
    assert_eq!(ending, Ending::Signaled(9));
    assert!(calls(id).contains(&Call::Kill(id)));
    let retired = fixture.home.retire(vec![exited], Sharing::Exclusive);
    assert_ne!(retired.retire, Retire::Unknown, "{:?}", retired.fault);
}

#[test]
fn a_retirement_that_cannot_be_read_is_unknown_and_blocks_later_starts() {
    let name = "producer::home::fake::tests::a_retirement_that_cannot_be_read_is_unknown_and_blocks_later_starts";
    let Some(driver) = selected() else {
        return each(name, &["fake:windows,retire-unknown"]);
    };
    let fixture = fixture(&driver);
    let (_, _, exited) = drain(fixture.start("true", None).expect("it starts"));
    let retired = fixture.home.retire(vec![exited], Sharing::Exclusive);
    assert_eq!(retired.retire, Retire::Unknown);
    assert!(retired.fault.is_some());
    assert!(owned::launches_blocked());
    assert!(
        fixture.start("true", None).is_err(),
        "no producer starts after an unknown retirement"
    );
}

#[test]
fn a_producer_process_that_leaves_its_session_is_flagged_and_retired() {
    let name = "producer::home::fake::tests::a_producer_process_that_leaves_its_session_is_flagged_and_retired";
    let Some(driver) = selected() else {
        return each(name, &["fake:macos,escape-one"]);
    };
    let fixture = fixture(&driver);
    let (out, _, exited) = drain(fixture.start("echo ran", None).expect("it starts"));
    assert_eq!(out, "ran\n");
    let retired = fixture.home.retire(vec![exited], Sharing::Exclusive);
    assert_eq!(retired.retire, Retire::Killed, "{:?}", retired.fault);
    assert!(
        retired
            .fault
            .as_deref()
            .is_some_and(|why| why.contains("left its session")),
        "{:?}",
        retired.fault
    );
    assert!(
        scan::members(fixture.unit())
            .expect("the census reads")
            .is_empty()
    );
}
