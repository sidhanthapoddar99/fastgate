//! Step 20 names the command that first held a suggestion, the one that last held it, the version of
//! fastgate each ran, and the version that set the status. The version stands beside the command,
//! because the store keeps a command for some time only.
//!
//! The history from before the step has times alone. A command looks for suggestions as its last
//! work, within a second of its end, so a time belongs to the command of the project that ended
//! within the two seconds after it, when exactly one did. Any other time stays unknown.

/// The one command that ended just after the time in this column of a suggestion, or NULL. The
/// longest command bounds how far back the search for its start goes.
macro_rules! the_command_at {
    ($what:literal, $ms:literal) => {
        concat!(
            "(SELECT CASE count(*) WHEN 1 THEN max(",
            $what,
            ") END FROM command_run WHERE project = suggestion.project
                AND started_ms <= suggestion.",
            $ms,
            " AND started_ms >= suggestion.",
            $ms,
            " - (SELECT max(whole_ns) / 1000000 FROM command_run)
                AND started_ms + whole_ns / 1000000 BETWEEN suggestion.",
            $ms,
            " AND suggestion.",
            $ms,
            " + 2000)"
        )
    };
}

pub(super) const HOLDERS: &str = concat!(
    "
ALTER TABLE suggestion ADD COLUMN first_run TEXT;
ALTER TABLE suggestion ADD COLUMN first_fastgate TEXT;
ALTER TABLE suggestion ADD COLUMN last_run TEXT;
ALTER TABLE suggestion ADD COLUMN last_fastgate TEXT;
ALTER TABLE suggestion ADD COLUMN set_fastgate TEXT;
UPDATE suggestion SET first_run = ",
    the_command_at!("id", "first_ms"),
    ", first_fastgate = ",
    the_command_at!("fastgate", "first_ms"),
    ", last_run = ",
    the_command_at!("id", "last_seen_ms"),
    ", last_fastgate = ",
    the_command_at!("fastgate", "last_seen_ms"),
    " WHERE seen > 0;
UPDATE suggestion SET set_fastgate = ",
    the_command_at!("fastgate", "set_ms"),
    " WHERE set_by = 'fastgate';
"
);
