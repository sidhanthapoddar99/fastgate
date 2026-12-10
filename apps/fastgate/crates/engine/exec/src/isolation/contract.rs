//! The contract every backend keeps, run against each one this host can run: the real `systemd`
//! and `group` backends and the fake's four profiles. Each test names the invariant it checks:
//!
//! - I1: no workload instruction runs before its release or outside its unit.
//! - I2: a unit's name is recorded before anything can run in it.
//! - I3: a target's unit sits inside its lease's unit, and so does a nested lease's.
//! - I4: a unit keeps its room until a census shows it empty at its backend's bar.
//! - I5: a dead supervisor frees no room while its tree may run.
//! - I6: a unit is retired by its census, never by its leader's exit.
//! - I7: no unit claims a limit it did not get.
//! - I8: an unknown answer carries its reason and is read again at the next ask.
//!
//! A sweeper that ends an orphaned tree does not exist yet, so the invariant that it never
//! touches a supervised lease has no test here. Each backend runs in a fresh process of this test
//! binary, because a backend takes this process's children and its reaper.

mod faults;
mod harness;
mod honesty;
mod nesting;
mod placement;
mod retirement;
mod unknown;
