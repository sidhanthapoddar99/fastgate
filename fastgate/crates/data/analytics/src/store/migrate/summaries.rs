//! Step 16 keeps the analytics as summaries written with each command, so a view reads a few rows
//! per hour instead of adding up every kept command again.
//!
//! An older build writes commands too and knows none of this, so every new command is queued in
//! `command_unsummed` by a trigger, whichever build writes it. A build that knows the summaries
//! adds every queued command in the transaction of its own, and a reader that finds the queue not
//! empty knows the summaries are behind. The step queues every kept command, so the first command
//! after it fills the summaries from what is kept.
//!
//! A run given `--filter` or `--case`, which keeps that text in `command_run.filter`, is narrowed,
//! and is summed apart from the full runs, so a view can leave narrowed runs out. A gap or a streak
//! counts as narrowed when the run that ends it is.
//!
//! A day's summaries go with the day: every build that drops a day from `command_day` drops them,
//! through the trigger on it.

pub(super) const SUMMARIES: &str = "
CREATE INDEX command_run_by_project ON command_run (project, started_ms);
CREATE TABLE command_unsummed (
  id TEXT PRIMARY KEY NOT NULL REFERENCES command_run (id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TRIGGER command_run_to_sum AFTER INSERT ON command_run BEGIN
  INSERT OR IGNORE INTO command_unsummed (id) VALUES (NEW.id);
END;
INSERT INTO command_unsummed (id) SELECT id FROM command_run;
CREATE TABLE hour_sum (
  day TEXT NOT NULL,
  hour INTEGER NOT NULL CHECK (hour BETWEEN 0 AND 23),
  starter TEXT NOT NULL,
  project TEXT NOT NULL,
  narrowed INTEGER NOT NULL CHECK (narrowed IN (0, 1)),
  runs INTEGER NOT NULL,
  passed INTEGER NOT NULL,
  failed INTEGER NOT NULL,
  not_run INTEGER NOT NULL,
  interrupted INTEGER NOT NULL,
  whole_ns INTEGER NOT NULL,
  waited_ns INTEGER NOT NULL,
  built_ns INTEGER NOT NULL,
  tested_ns INTEGER NOT NULL,
  parts_unknown INTEGER NOT NULL,
  tests INTEGER NOT NULL,
  tests_unknown INTEGER NOT NULL,
  reused INTEGER NOT NULL,
  saved_ns INTEGER NOT NULL,
  saved_unknown INTEGER NOT NULL,
  cpu_ns INTEGER NOT NULL,
  cpu_unknown INTEGER NOT NULL,
  reserved_most INTEGER,
  reserved_unknown INTEGER NOT NULL,
  peak_most INTEGER,
  peak_unknown INTEGER NOT NULL,
  waited_memory INTEGER NOT NULL,
  everything INTEGER NOT NULL,
  no_cache INTEGER NOT NULL,
  args_unknown INTEGER NOT NULL,
  in_session INTEGER NOT NULL,
  same_again INTEGER NOT NULL,
  oldest_ms INTEGER NOT NULL,
  PRIMARY KEY (day, hour, starter, project, narrowed)
) STRICT, WITHOUT ROWID;
CREATE TABLE session_day (
  day TEXT NOT NULL,
  starter TEXT NOT NULL,
  narrowed INTEGER NOT NULL CHECK (narrowed IN (0, 1)),
  session TEXT NOT NULL,
  PRIMARY KEY (day, starter, narrowed, session)
) STRICT, WITHOUT ROWID;
CREATE TABLE starter_spread (
  day TEXT NOT NULL,
  starter TEXT NOT NULL,
  narrowed INTEGER NOT NULL CHECK (narrowed IN (0, 1)),
  kind TEXT NOT NULL CHECK (kind IN ('gap', 'green')),
  bucket INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (day, starter, narrowed, kind, bucket)
) STRICT, WITHOUT ROWID;
CREATE TABLE session_state (
  session TEXT PRIMARY KEY NOT NULL,
  day TEXT NOT NULL,
  last_ms INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE session_project (
  session TEXT NOT NULL REFERENCES session_state (session) ON DELETE CASCADE,
  project TEXT NOT NULL,
  passed_commit TEXT,
  passed_args TEXT,
  streak INTEGER,
  PRIMARY KEY (session, project)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER sums_of_a_dropped_day AFTER DELETE ON command_day BEGIN
  DELETE FROM hour_sum WHERE day = OLD.day;
  DELETE FROM session_day WHERE day = OLD.day;
  DELETE FROM starter_spread WHERE day = OLD.day;
  DELETE FROM session_state WHERE day = OLD.day;
END;
";
