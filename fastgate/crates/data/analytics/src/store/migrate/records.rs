//! Step 24 keeps what a later look at the runs needs to say which of them did the same work: what
//! each target worked on, how it was built, what was asked of it and what else its pass rests on,
//! each on its own. NULL always means that nobody knows, as in every row an older fastgate wrote.
//!
//! A hash is a number of 63 bits, because an export keeps numbers and leaves blobs out.
//!
//! `command_proof` has a row for each target, part and unit of a command, whether it ran, an earlier
//! pass answered it or it never started, so that no one of the three tables of its costs can lack
//! what the others have.
//!
//! `command_cases` names its command without a reference: a gate of an older fastgate
//! writes its tests before itself.

pub(super) const RECORDS: &str = "
ALTER TABLE command_run ADD COLUMN shared_folder_wait_ns INTEGER;
ALTER TABLE command_run ADD COLUMN changed_files TEXT;
ALTER TABLE command_run ADD COLUMN changed_count INTEGER;
CREATE TABLE command_proof (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  target TEXT NOT NULL,
  part TEXT NOT NULL,
  work INTEGER,
  build TEXT,
  filtered INTEGER,
  packages TEXT,
  doctests INTEGER,
  evidence INTEGER,
  checked TEXT,
  checked_why TEXT,
  first_red_ns INTEGER,
  needs TEXT,
  PRIMARY KEY (command_id, kind, target, part)
) STRICT, WITHOUT ROWID;
CREATE TABLE command_step (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  step TEXT NOT NULL,
  status TEXT NOT NULL,
  start_ns INTEGER,
  wall_ns INTEGER NOT NULL,
  start_wait_ns INTEGER,
  PRIMARY KEY (command_id, kind, step)
) STRICT, WITHOUT ROWID;
CREATE TABLE case_list (
  id INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  digest INTEGER NOT NULL,
  cases INTEGER NOT NULL,
  last_ms INTEGER NOT NULL,
  names BLOB NOT NULL,
  UNIQUE (project, digest)
) STRICT;
CREATE TABLE command_cases (
  command_id TEXT NOT NULL,
  project TEXT NOT NULL,
  target TEXT NOT NULL,
  part TEXT NOT NULL,
  ended_ms INTEGER NOT NULL,
  list_id INTEGER NOT NULL,
  whole INTEGER NOT NULL,
  unproved BLOB NOT NULL,
  PRIMARY KEY (command_id, target, part)
) STRICT, WITHOUT ROWID;
";
