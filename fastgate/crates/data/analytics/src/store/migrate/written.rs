//! Step 31 keeps what the compilers of each target wrote to memory, why a Cargo build kept its files
//! out of it, and what a reused pass would have written. NULL: nobody measured it, as in every row
//! that an older fastgate wrote.
//!
//! The sums of a day count what they know and not what they lack. An older build adds to the same
//! rows and leaves these columns as they are, so what it ran is counted as unknown by itself.
//!
//! `build_day` counts the Cargo builds of each day by why they kept out of RAM. An empty `skipped`
//! is a build whose files were there.

pub(super) const WRITTEN: &str = "
ALTER TABLE command_target ADD COLUMN ram_bytes INTEGER;
ALTER TABLE command_target ADD COLUMN ram_skipped TEXT;
ALTER TABLE command_reused ADD COLUMN saved_bytes INTEGER;
ALTER TABLE target_day ADD COLUMN ram_bytes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE target_day ADD COLUMN ram_known INTEGER NOT NULL DEFAULT 0;
ALTER TABLE target_day ADD COLUMN saved_bytes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE target_day ADD COLUMN saved_bytes_known INTEGER NOT NULL DEFAULT 0;
CREATE TABLE build_day (
  day TEXT NOT NULL,
  project TEXT NOT NULL,
  skipped TEXT NOT NULL,
  builds INTEGER NOT NULL,
  PRIMARY KEY (day, project, skipped)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER builds_of_a_dropped_day AFTER DELETE ON command_day BEGIN
  DELETE FROM build_day WHERE day = OLD.day;
END;
";

/// Older binaries can still write commands. Their unmeasured steps contribute no samples.
pub(super) const RECIPE_CACHE: &str = "
CREATE TABLE recipe_cache_day (
  day TEXT NOT NULL,
  project TEXT NOT NULL,
  in_ram INTEGER NOT NULL,
  on_disk INTEGER NOT NULL,
  ram_bytes INTEGER NOT NULL,
  unknown INTEGER NOT NULL,
  PRIMARY KEY (day, project)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER recipe_cache_of_a_dropped_day AFTER DELETE ON command_day BEGIN
  DELETE FROM recipe_cache_day WHERE day = OLD.day;
END;
";
