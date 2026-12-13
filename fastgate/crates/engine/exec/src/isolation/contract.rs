//! The contract every backend keeps, run against each one this host can run: the real `systemd`
//! and `group` backends and the fake's four profiles. Each test names the invariant it checks:
//!
//! - I1: no workload instruction runs before its release or outside its unit.
//! - I2: a unit's name is recorded before anything can run in it.
//! - I3: a target's unit sits inside its lease's unit, and so does a nested lease's.
//! - I4: a unit keeps its room until a census shows it empty at its backend's bar.
//! - I5: a dead supervisor frees no room while its tree may run, and a backend that sweeps ends
//!   the tree once the supervisor is proved dead.
//! - I6: a unit is retired by its census, never by its leader's exit. The I4 test and the
//!   scenario test check it.
//! - I7: no unit claims a limit it did not get.
//! - I8: an unknown answer carries its reason and is read again at the next ask.
//! - I9: a sweeper never touches a unit whose supervisor lives, or one it cannot prove is the
//!   run's, and two sweepers that race end the tree once and reach nothing outside it.
//!
//! The scenario test runs the run model's unit-level scenario on every backend: leaves run apart
//! except in a process group, and a hard stop ends a leaf. A dead supervisor, an escaped process
//! and a cap are the I5 and fault tests.
//!
//! The tracking tests check that a unit keeps a process that cleared its environment or whose
//! parent exited, and that a lease made inside a unit by another process stays inside it. The
//! fake finds a process by a variable, a ledger and its ancestry, so it misses one whose
//! environment was cleared and whose parent exited before any census saw it; only the real
//! backends, which the kernel tracks, are held to that case.
//!
//! Whether a lease's lock is held is the queue's to read, so the half of I9 that keeps a sweeper
//! off a locked lease is tested with the queue's claim. Each backend runs in a fresh process of
//! this test binary, because a backend takes this process's children and its reaper.

mod faults;
mod harness;
mod honesty;
mod nesting;
mod placement;
mod retirement;
mod scenarios;
mod sweep;
mod tracking;
mod unknown;
