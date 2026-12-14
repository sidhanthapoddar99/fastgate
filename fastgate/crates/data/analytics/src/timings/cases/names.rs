//! The names of one target's cases. Each has a number in its target, which the packed runs use.

use rusqlite::Connection;

/// One case as a run named it. A case whose shown name changes gets a second number, so each run
/// keeps the name it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Name {
    pub number: u32,
    /// The case is a whole command with no report.
    pub whole: bool,
    pub key: String,
    pub id: String,
}

/// Every name of the group, in order of its number.
pub(super) fn of_group(conn: &Connection, group: i64) -> rusqlite::Result<Vec<Name>> {
    conn.prepare_cached(
        "SELECT number, whole, case_key, case_id FROM case_name WHERE group_id = ?1
         ORDER BY number",
    )?
    .query_map([group], |row| {
        Ok(Name {
            number: row.get(0)?,
            whole: row.get(1)?,
            key: row.get(2)?,
            id: row.get(3)?,
        })
    })?
    .collect()
}

/// Walks `numbers`, which rise or stay, beside `names`: the place of each one's name, or `None`
/// for a number with no name. Both are in order, so it takes one step per case.
pub(super) struct Places<'n> {
    names: &'n [Name],
    at: usize,
}

impl<'n> Places<'n> {
    pub(super) fn new(names: &'n [Name]) -> Self {
        Self { names, at: 0 }
    }

    pub(super) fn of(&mut self, number: u32) -> Option<usize> {
        while self.names.get(self.at)?.number < number {
            self.at += 1;
        }
        (self.names[self.at].number == number).then_some(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_finds_its_name_and_a_missing_one_finds_none() {
        let names: Vec<Name> = [2, 5, 9]
            .into_iter()
            .map(|number| Name {
                number,
                whole: false,
                key: number.to_string(),
                id: number.to_string(),
            })
            .collect();
        let mut places = Places::new(&names);
        let found: Vec<_> = [2, 2, 4, 9, 10].map(|number| places.of(number)).into();
        assert_eq!(found, [Some(0), Some(0), None, Some(2), None]);
    }
}
