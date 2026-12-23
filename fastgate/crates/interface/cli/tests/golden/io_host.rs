//! The computer a case brings itself, for what fastgate says of the write counter. A person turns
//! that counter on, so a case that read this computer would fail from that day on.

use std::fs::File;
use std::time::{Duration, SystemTime};

/// How far the counter is turned on.
#[derive(Clone, Copy)]
pub(super) enum State {
    Off,
    /// The change is in place, and the user manager runs since before it.
    Waits,
    On,
}

impl State {
    pub(super) const ALL: [Self; 3] = [Self::Off, Self::Waits, Self::On];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Waits => "waits",
            Self::On => "on",
        }
    }
}

/// The files that fastgate reads in place of this computer's, in one [`State`].
pub(super) struct IoHost(tempfile::TempDir);

impl IoHost {
    pub(super) fn new(state: State) -> Self {
        let host = Self(tempfile::tempdir().expect("a stand-in host"));
        let (without, with) = ("cpu memory pids\n", "cpu io memory pids\n");
        let (configured, manager) = match state {
            State::Off => (without, without),
            State::Waits => (with, without),
            State::On => (with, with),
        };
        host.write("kernel", "cpuset cpu io memory hugetlb pids\n");
        host.write("configured", configured);
        host.write("manager", manager);
        host.made("started", 100);
        match state {
            State::Off => {}
            State::Waits => host.made("drop-in", 50),
            State::On => host.made("drop-in", 200),
        }
        host
    }

    /// What makes a test build read these files.
    pub(super) fn env(&self) -> (&str, &str) {
        let path = self.0.path().to_str().expect("a UTF-8 path");
        ("FG_TEST_IO_HOST", path)
    }

    fn write(&self, name: &str, controllers: &str) {
        std::fs::write(self.0.path().join(name), controllers).expect("a list of controllers");
    }

    /// Makes the file `name`, as if `ago` seconds ago.
    fn made(&self, name: &str, ago: u64) {
        let file = File::create(self.0.path().join(name)).expect("a file");
        let at = SystemTime::now() - Duration::from_secs(ago);
        file.set_modified(at).expect("its time");
    }
}
