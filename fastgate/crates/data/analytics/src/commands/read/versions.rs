//! The versions of fastgate that the kept commands ran under.

use super::period::asked;
use crate::Reader;

/// Every version that made a kept command, the one whose first command is the newest first.
pub fn versions(reader: &Reader) -> fastgate_diag::Result<Vec<String>> {
    asked(reader, Vec::new(), |conn, _| {
        let sql = "SELECT fastgate FROM command_run WHERE fastgate != ''
                   GROUP BY fastgate ORDER BY min(started_ms) DESC, fastgate";
        let mut statement = conn.prepare(sql)?;
        let found = statement.query_map([], |row| row.get(0))?;
        found.collect()
    })
}
