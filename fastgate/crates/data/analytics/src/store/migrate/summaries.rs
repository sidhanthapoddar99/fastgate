//! Step 16 keeps the analytics as summaries written with each command, so a view reads a few rows
//! per hour instead of adding up every kept command again.
//!
//! An older build writes commands too and knows none of this, so every new command is queued in
//! `command_unsummed` by a trigger, whichever build writes it. A build that knows the summaries
//! adds every queued command in the transaction of its own, and a reader folds the queue in memory
//! the same way. The step queues every kept command, so the first command after it fills the
//! summaries from what is kept.
//!
//! A run given `--filter` or `--case`, which keeps that text in `command_run.filter`, is narrowed,
//! and is summed apart from the full runs, so a view can leave narrowed runs out. A session is
//! folded twice, over its full runs only (`full_only` 1) and over every run (0), because a
//! narrowed run between two full ones would otherwise end a full streak, shorten a full gap or
//! break a full repeat.
//!
//! A day's summaries go with the day: every build that drops a day from `command_day` drops them,
//! through the trigger on it.
//!
//! The list of runs reads its rows in windows by start, and a run counts in a range by when it
//! ended, so it asks for the longest kept run to know how far before the range a run in it can
//! have started: `command_run_by_whole` answers that without reading every command.
//!
//! The causes read costs the causes it lists, not every failure kept of them. So each failure
//! carries the project, worktree and start of its command, filled by a trigger whichever build
//! writes it, and `command_failure_by_place` holds them with the command: a cause's commands and
//! worktrees are counted inside it, and the newest failures of each worktree are read along it.
//! A pass of the same work is looked for along `command_run_by_worktree`, among the commands of
//! that worktree only.

pub(super) const SUMMARIES: &str = "
CREATE INDEX command_run_by_project ON command_run (project, started_ms);
CREATE INDEX command_run_by_whole ON command_run (whole_ns);
CREATE INDEX command_run_by_worktree ON command_run (worktree, started_ms);
ALTER TABLE command_failure ADD COLUMN project TEXT;
ALTER TABLE command_failure ADD COLUMN worktree TEXT;
ALTER TABLE command_failure ADD COLUMN started_ms INTEGER;
UPDATE command_failure SET (project, worktree, started_ms) = (
  SELECT c.project, c.worktree, c.started_ms FROM command_run c WHERE c.id = command_id);
CREATE TRIGGER command_failure_placed AFTER INSERT ON command_failure BEGIN
  UPDATE command_failure SET (project, worktree, started_ms) = (
    SELECT c.project, c.worktree, c.started_ms FROM command_run c WHERE c.id = NEW.command_id)
  WHERE rowid = NEW.rowid;
END;
DROP INDEX command_failure_by_cause;
CREATE INDEX command_failure_by_place
  ON command_failure (cause_key, project, worktree, started_ms, command_id);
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
  same_again_full INTEGER NOT NULL,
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
  full_only INTEGER NOT NULL CHECK (full_only IN (0, 1)),
  kind TEXT NOT NULL CHECK (kind IN ('gap', 'green')),
  bucket INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (day, starter, full_only, kind, bucket)
) STRICT, WITHOUT ROWID;
CREATE TABLE session_state (
  session TEXT NOT NULL,
  full_only INTEGER NOT NULL CHECK (full_only IN (0, 1)),
  day TEXT NOT NULL,
  last_ms INTEGER NOT NULL,
  PRIMARY KEY (session, full_only)
) STRICT, WITHOUT ROWID;
CREATE TABLE session_project (
  session TEXT NOT NULL,
  full_only INTEGER NOT NULL,
  project TEXT NOT NULL,
  passed_commit TEXT,
  passed_args TEXT,
  streak INTEGER,
  PRIMARY KEY (session, full_only, project),
  FOREIGN KEY (session, full_only) REFERENCES session_state (session, full_only)
    ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE day_command (
  day TEXT NOT NULL,
  project TEXT NOT NULL,
  narrowed INTEGER NOT NULL CHECK (narrowed IN (0, 1)),
  passed INTEGER NOT NULL,
  failed INTEGER NOT NULL,
  not_run INTEGER NOT NULL,
  interrupted INTEGER NOT NULL,
  waited_ns INTEGER NOT NULL,
  ready_ns INTEGER NOT NULL,
  built_ns INTEGER NOT NULL,
  tested_ns INTEGER NOT NULL,
  finished_ns INTEGER NOT NULL,
  parts_unknown INTEGER NOT NULL,
  PRIMARY KEY (day, project, narrowed)
) STRICT, WITHOUT ROWID;
CREATE TABLE day_whole_spread (
  day TEXT NOT NULL,
  project TEXT NOT NULL,
  narrowed INTEGER NOT NULL CHECK (narrowed IN (0, 1)),
  bucket INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (day, project, narrowed, bucket)
) STRICT, WITHOUT ROWID;
CREATE TABLE target_day (
  day TEXT NOT NULL,
  project TEXT NOT NULL,
  kind TEXT NOT NULL,
  target TEXT NOT NULL,
  worktree TEXT NOT NULL,
  narrowed INTEGER NOT NULL CHECK (narrowed IN (0, 1)),
  first_ms INTEGER,
  first_commit TEXT,
  runs INTEGER NOT NULL,
  failed INTEGER NOT NULL,
  reused INTEGER NOT NULL,
  wall_ns INTEGER NOT NULL,
  saved_ns INTEGER NOT NULL,
  saved_unknown INTEGER NOT NULL,
  write_bytes INTEGER NOT NULL,
  write_unknown INTEGER NOT NULL,
  cpu_ns INTEGER NOT NULL,
  cpu_unknown INTEGER NOT NULL,
  cpu_wall_ns INTEGER NOT NULL,
  build_ns INTEGER NOT NULL,
  test_ns INTEGER NOT NULL,
  phases_unknown INTEGER NOT NULL,
  phases_wall_ns INTEGER NOT NULL,
  PRIMARY KEY (day, project, kind, target, worktree, narrowed)
) STRICT, WITHOUT ROWID;
CREATE TABLE target_full_spread (
  day TEXT NOT NULL,
  project TEXT NOT NULL,
  kind TEXT NOT NULL,
  target TEXT NOT NULL,
  worktree TEXT NOT NULL,
  bucket INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (day, project, kind, target, worktree, bucket)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER sums_of_a_dropped_day AFTER DELETE ON command_day BEGIN
  DELETE FROM day_command WHERE day = OLD.day;
  DELETE FROM day_whole_spread WHERE day = OLD.day;
  DELETE FROM target_day WHERE day = OLD.day;
  DELETE FROM target_full_spread WHERE day = OLD.day;
  DELETE FROM hour_sum WHERE day = OLD.day;
  DELETE FROM session_day WHERE day = OLD.day;
  DELETE FROM starter_spread WHERE day = OLD.day;
  DELETE FROM session_state WHERE day = OLD.day;
END;
";
