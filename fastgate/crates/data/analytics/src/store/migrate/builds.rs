//! Step 27 keeps why something of a run waited, and the builds that served more than one target.
//! NULL: nobody recorded it, or there was no such wait. `queued_for` is a word of `WaitFor`.
//!
//! `command_build` has a row for each target that took its tests from a build that another target of
//! the command made, with all that is known of that build. So a build that served one target alone
//! has none: its time is that target's own. `shared_builds` counts the builds, so that a run
//! without one and a run that did not record them are not the same.

pub(super) const BUILDS: &str = "
ALTER TABLE command_run ADD COLUMN shared_builds INTEGER;
ALTER TABLE command_target ADD COLUMN queued_ns INTEGER;
ALTER TABLE command_target ADD COLUMN queued_for TEXT;
ALTER TABLE command_target ADD COLUMN start_wait_ns INTEGER;
CREATE TABLE command_build (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  maker TEXT NOT NULL,
  start_ns INTEGER NOT NULL,
  wall_ns INTEGER NOT NULL,
  cpu_ns INTEGER,
  status TEXT NOT NULL,
  packages TEXT NOT NULL,
  waited_ns INTEGER NOT NULL,
  PRIMARY KEY (command_id, target, maker, start_ns)
) STRICT, WITHOUT ROWID;
";
