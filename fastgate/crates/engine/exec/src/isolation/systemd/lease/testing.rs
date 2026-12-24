//! Hooks for tests of the queue that drive a lease's slice: built only for tests, never shipped.

use super::client;
use super::{Slice, SliceMemory, SliceOwnership};
use crate::isolation::systemd::cgroup::manager::{manager_cgroup_path, user_command};
use crate::isolation::systemd::client::{Capture, run};
use crate::isolation::systemd::scope::RetirementError;
use rustix::fd::OwnedFd;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// What a stalled pin reports when it blocks, and what lets it go on.
type Stall = (Sender<()>, Receiver<()>);

thread_local! {
    static PIN: RefCell<Option<Stall>> = const { RefCell::new(None) };
}

pub(super) fn take_pin_stall() -> Option<Stall> {
    PIN.take()
}

pub(super) fn stall_probe(stall: Option<Stall>) {
    if let Some((entered, released)) = stall {
        entered.send(()).expect("report a blocked probe");
        let _ = released.recv_timeout(std::time::Duration::from_secs(3));
    }
}

impl SliceMemory {
    /// What a run whose slice counted no event leaves behind.
    pub fn quiet(owner: SliceOwnership) -> Self {
        Self {
            owner,
            kills: 0,
            local_oom: 0,
            local_max: 0,
            max: 0,
            cpu_usec: None,
            kernel_memory_peak: None,
            cap_at_peak: None,
        }
    }
}

/// Runs `work` with the next cgroup pin on this thread blocked in the bounded reader, and checks
/// that `work` reached it. Every reader shares one pool, so a caller stalls one worker at a time.
pub fn with_stalled_pin<T>(work: impl FnOnce() -> T) -> T {
    let (entered, seen) = mpsc::channel();
    let (release, released) = mpsc::channel();
    PIN.replace(Some((entered, released)));
    let result = work();
    assert!(
        take_pin_stall().is_none(),
        "the operation attempted a probe"
    );
    seen.try_recv().expect("the worker entered the probe");
    release.send(()).expect("the worker is still blocked");
    result
}

/// Whether the cgroup at `dir` holds a process, or `None` when its events cannot be read.
pub fn populated(dir: &Path) -> Option<bool> {
    std::fs::read_to_string(dir.join("cgroup.events"))
        .ok()
        .map(|text| text.lines().any(|line| line == "populated 1"))
}

/// The verified ownership of `created` once the manager has realized it.
pub fn bind_live(slice: &Slice, created: &SliceOwnership) -> SliceOwnership {
    let end = client::deadline();
    loop {
        if let Ok(bound) = slice.bind_ownership(created) {
            return bound;
        }
        assert!(Instant::now() < end, "the unit did not become active");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Runs `systemctl --user <action>` on the slice, as another tool would.
pub fn fixture_command(slice: &Slice, action: &str) {
    let (status, _) = run(
        user_command("systemctl").args(["--user", action, "--", &slice.name]),
        Capture::None,
        Duration::from_secs(5),
    )
    .expect("stop fixture's first unit");
    assert!(status.success());
}

/// Starts `argv` in the slice's scope, with a pipe for its input. A shell waits until it is in
/// the scope, then becomes the command.
pub fn start_in_scope(
    slice: &Slice,
    argv: &[std::ffi::OsString],
    memory_max: Option<u64>,
) -> std::process::Child {
    const WAIT: &str =
        r#"until [[ $(< /proc/self/cgroup) == *"/$0" ]]; do sleep 0.01; done; exec -- "$@""#;
    let child = std::process::Command::new("/bin/bash")
        .args(["-p", "-c", WAIT, &slice.scope])
        .args(argv)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("the payload's shell");
    slice
        .start_scope(child.id(), "test", memory_max, client::deadline())
        .expect("the slice's scope");
    child
}

/// A sleeping payload in the slice's scope, started once the scope holds it.
pub fn start_payload(slice: &Slice) -> std::process::Child {
    let payload = start_in_scope(slice, &["/bin/sleep".into(), "30".into()], None);
    let end = Instant::now() + Duration::from_secs(5);
    let scope = slice.dir().join(&slice.scope);
    while populated(&scope) != Some(true) {
        assert!(Instant::now() < end, "replacement never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    payload
}

/// Why this process may not put a child of its own into a [`CgroupKeeper`]. The kernel asks for the
/// right to write in the closest group above both places, and a process outside the user manager's
/// tree, such as one of a login over ssh, has none there.
pub fn cannot_keep() -> Option<String> {
    let tree = manager_cgroup_path();
    let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let mut places = own.lines().filter_map(|line| line.strip_prefix("0::"));
    let inside = places.any(|place| Path::new(place).starts_with(&tree));
    (!inside).then(|| format!("this process is outside {tree}, so it may move no process into it"))
}

/// A process kept in a cgroup below the slice that systemd does not know about, so a restart of
/// the slice keeps its inode.
pub struct CgroupKeeper {
    child: std::process::Child,
    subtree: PathBuf,
}

impl CgroupKeeper {
    pub fn new(dir: &Path) -> Self {
        // A process outside systemd's unit membership makes trimming fail on restart.
        let subtree = dir.join("keep-during-restart");
        std::fs::create_dir(&subtree).expect("fixture subtree");
        let child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("fixture keeper");
        let keeper = Self { child, subtree };
        std::fs::write(
            keeper.subtree.join("cgroup.procs"),
            keeper.child.id().to_string(),
        )
        .expect("hold the original cgroup busy");
        keeper
    }
}

impl Drop for CgroupKeeper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir(&self.subtree);
    }
}

/// Stops the slice as [`Slice::stop_owned`] does, handing the pinned cgroup to `retire` in place
/// of the real retirement, so a test can act between the pin and the stop.
pub fn stop_with(
    slice: &Slice,
    owned: &SliceOwnership,
    now: bool,
    retire: impl FnOnce(OwnedFd, &str, Instant, bool) -> Result<(), RetirementError>,
) -> Result<(), RetirementError> {
    slice.stop_with(owned, now, retire)
}

/// The real retirement of a pinned cgroup, for a test's [`stop_with`] to call.
pub fn retire_pinned(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
) -> Result<(), RetirementError> {
    super::ownership::retire_pinned(group, invocation, deadline, wait)
}

/// A lease slice made as the launcher makes it, with a process placed in it, read back, then
/// retired: what it held and what its cgroup files reported.
#[derive(Debug)]
pub struct LiveSlice {
    pub applied: crate::capabilities::Applied,
    /// `memory.max`, `memory.swap.max` and `cpu.weight`, as the kernel reported them.
    pub reported: [String; 3],
    pub memory_high: String,
}

/// Makes a gated lease slice for `run` with a cap of `bytes` and CPU weight `weight`, places a
/// sleeping process in it, reads its limits back, and retires it.
pub fn live_slice(run: &fastgate_base::RunId, bytes: u64, weight: u32) -> LiveSlice {
    let slice = Slice::for_run(run);
    let created = slice
        .create_held(None, run.as_str(), bytes, weight, super::MemoryHigh::Gate)
        .expect("the lease's slice");
    let bound = bind_live(&slice, &created);
    let mut payload = start_payload(&slice);
    let dir = slice.dir();
    let asked = super::Asked {
        memory: Some(bytes),
        memory_high: None,
        swap_off: true,
        weight: Some(weight),
    };
    let applied = super::read_back(&dir, &asked);
    let file = |name: &str| {
        std::fs::read_to_string(dir.join(name))
            .unwrap_or_else(|e| panic!("{name} could not be read: {e}"))
            .trim()
            .to_owned()
    };
    let reported = ["memory.max", "memory.swap.max", "cpu.weight"].map(file);
    let memory_high = file("memory.high");
    let _ = payload.kill();
    let _ = payload.wait();
    slice.stop_owned(&bound, false).expect("retire the slice");
    LiveSlice {
        applied,
        reported,
        memory_high,
    }
}
