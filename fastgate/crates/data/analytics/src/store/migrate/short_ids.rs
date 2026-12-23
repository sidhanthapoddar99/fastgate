//! Step 19 keeps each command's short ID, which a person copies and an agent asks about, with an
//! index that finds a command by the ID's first characters. It is kept and not only worked out,
//! because an export hides private words of the arguments, and a hash over what is left would be
//! another one.
//!
//! No SQL works the ID out, so the step leaves every row without one, as an older build does with
//! the rows it writes later. Each command kept by a build that knows short IDs fills in some of
//! them, the newest first, and a reader works out a missing one the same way.
//!
//! `report` is where the command's report was written. The folder of a gate's report has another
//! name than the gate's own ID.

pub(super) const SHORT_IDS: &str = "
ALTER TABLE command_run ADD COLUMN short_id TEXT;
ALTER TABLE command_run ADD COLUMN report TEXT;
CREATE INDEX command_run_by_short_id ON command_run (short_id);
";
