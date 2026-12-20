//! The folders one walk of the ignored files listed. A kept row of the index that the look did not
//! visit is gone when its folder was listed; a row anywhere else may belong to another look's
//! files and stays. A file that is there but that this look no longer counts loses its row too,
//! which costs a read later and never an answer.

use std::collections::BTreeSet;
use std::path::Path;

#[derive(Default)]
pub(super) struct Cover {
    /// The folders whose entries were listed, relative to the checkout's top, one entry each.
    pub(super) listed: Vec<String>,
}

impl Cover {
    /// Notes that the folder at `folder` was listed.
    pub(super) fn listed(&mut self, folder: &str) {
        #[cfg(test)]
        crate::files::tests::listed_ignored(folder);
        self.listed.push(folder.to_owned());
    }

    /// Splits the rows the look did not visit into those that are gone, because their folder was
    /// listed, and those that stay.
    pub(super) fn split<'a>(
        &self,
        unvisited: Vec<&'a String>,
    ) -> (Vec<&'a String>, Vec<&'a String>) {
        if unvisited.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let listed: BTreeSet<&str> = self.listed.iter().map(String::as_str).collect();
        let in_listed = |path: &&String| {
            let parent = Path::new(path.as_str()).parent().and_then(Path::to_str);
            parent.is_some_and(|parent| listed.contains(parent))
        };
        unvisited.into_iter().partition(in_listed)
    }
}

#[cfg(test)]
mod tests {
    use super::Cover;

    #[test]
    fn only_a_listed_folder_says_an_unvisited_row_is_gone() {
        let mut cover = Cover::default();
        cover.listed("dist");
        let rows = ["dist/b.js", "dist/sub/c.js", "other/d.js", "top.log"].map(String::from);
        let (gone, stays) = cover.split(rows.iter().collect());
        assert_eq!(gone, [&rows[0]], "listed and not visited");
        assert_eq!(stays, [&rows[1], &rows[2], &rows[3]], "folders not listed");
    }
}
