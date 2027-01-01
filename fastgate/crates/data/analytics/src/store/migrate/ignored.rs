//! Step 32 calls a suggestion that somebody set aside `ignored`, keeps why, and keeps what a
//! warning last said, so a later run can show it without looking for it again.

/// A check on a column cannot change in place, so the table is made again.
pub(super) const IGNORED: &str = "
CREATE TABLE suggestion_now (
  project TEXT NOT NULL,
  key TEXT NOT NULL,
  first_ms INTEGER NOT NULL,
  last_seen_ms INTEGER,
  seen INTEGER NOT NULL CHECK (seen >= 0),
  missing INTEGER NOT NULL CHECK (missing >= 0),
  status TEXT NOT NULL CHECK (status IN ('not-started', 'in-progress', 'fixed', 'ignored')),
  set_by TEXT CHECK (set_by IN ('person', 'fastgate')),
  set_ms INTEGER,
  first_run TEXT,
  first_fastgate TEXT,
  last_run TEXT,
  last_fastgate TEXT,
  set_fastgate TEXT,
  ignored TEXT,
  told TEXT,
  PRIMARY KEY (project, key)
) STRICT;
INSERT INTO suggestion_now (project, key, first_ms, last_seen_ms, seen, missing, status, set_by,
    set_ms, first_run, first_fastgate, last_run, last_fastgate, set_fastgate)
  SELECT project, key, first_ms, last_seen_ms, seen, missing,
    CASE status WHEN 'dropped' THEN 'ignored' ELSE status END, set_by,
    set_ms, first_run, first_fastgate, last_run, last_fastgate, set_fastgate
  FROM suggestion;
DROP TABLE suggestion;
ALTER TABLE suggestion_now RENAME TO suggestion;
";
