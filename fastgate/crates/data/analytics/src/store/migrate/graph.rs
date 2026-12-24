//! Step 26 keeps what the project's run graph would have done beside what the passes did, for as long
//! as only the passes decide. Reports hold it too, but on a busy machine they are gone within hours.
//!
//! `command_graph` has a row only where the two did not say the same, and where the graph had a
//! green result and the work ran all the same. `command_graph_alike` adds up all others. `timed` and
//! `cored` say how many of its `times` are in each sum: the time of the others is not known. `why`
//! is empty where both said the same.

pub(super) const GRAPH: &str = "
CREATE TABLE command_graph (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  target TEXT NOT NULL,
  part TEXT NOT NULL,
  result TEXT NOT NULL,
  ran INTEGER NOT NULL,
  origin TEXT,
  ended TEXT,
  why TEXT,
  time_ns INTEGER,
  core_ns INTEGER,
  PRIMARY KEY (command_id, kind, target, part)
) STRICT, WITHOUT ROWID;
CREATE TABLE command_graph_alike (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  result TEXT NOT NULL,
  ran INTEGER NOT NULL,
  why TEXT NOT NULL,
  times INTEGER NOT NULL,
  time_ns INTEGER NOT NULL,
  timed INTEGER NOT NULL,
  core_ns INTEGER NOT NULL,
  cored INTEGER NOT NULL,
  PRIMARY KEY (command_id, kind, result, ran, why)
) STRICT, WITHOUT ROWID;
";
