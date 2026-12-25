//! What a look says of the project alone, for a caller that needs the files of one folder and not
//! the key of a target.

use super::seen::Kind;
use super::{Files, InputKind, InputStamp};

impl Files {
    /// Each file that Git lists below the project's folder and that is on disk, by its path from
    /// there, sorted, with the stamp of its content. A link that leads to no file, a repository of
    /// its own and what this look did not read have no stamp, so a caller looks at these itself.
    pub fn of_project(&self) -> impl Iterator<Item = (&str, Option<InputStamp>)> {
        self.table.rows().filter_map(|(path, seen)| {
            let name = path.strip_prefix(self.repo.prefix.as_str())?;
            if seen.is_some_and(|seen| seen.kind == Kind::Absent) {
                return None;
            }
            let seen = seen.filter(|seen| seen.kind != Kind::Link || seen.behind.is_some());
            let stamp = seen.map(|seen| {
                let input = (name.into(), InputKind::Content);
                InputStamp::listed(input, seen.sealed(), seen.revision())
            });
            Some((name, stamp))
        })
    }
}
