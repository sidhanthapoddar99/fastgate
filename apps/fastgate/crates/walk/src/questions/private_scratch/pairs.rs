//! Handles two-name operations without letting a foreign inode become owned scratch.

use super::{
    Made, Scratch, check_names,
    lookup::{Located, Object},
    refused, spelled,
};
use crate::Refusal;
use fastgate_answer::Kind;
use fastgate_observe::Question;
use std::path::PathBuf;

pub(super) fn is_pair(question: &Question) -> bool {
    matches!(
        question.call,
        "link" | "linkat" | "rename" | "renameat" | "renameat2"
    )
}

impl Scratch<'_> {
    pub(in super::super) fn pair(
        &mut self,
        source: &Question,
        dest: &Question,
    ) -> Result<(), Refusal> {
        let (source_path, source_kind) = self.pair_path(source)?;
        let (dest_path, dest_kind) = self.pair_path(dest)?;
        if !source.outcome.is_ok()
            || !dest.outcome.is_ok()
            || source_path == self.root
            || dest_path == self.root
            || source.flag("AT_EMPTY_PATH")
        {
            return Err(refused(source, &source_path));
        }
        if source.call.starts_with("link") {
            self.link(source, &source_path, &dest_path, source_kind, dest_kind)
        } else {
            self.rename(source, &source_path, &dest_path, source_kind, dest_kind)
        }
    }

    fn pair_path(&mut self, question: &Question) -> Result<(PathBuf, Object), Refusal> {
        let path = spelled(question);
        check_names(&super::super::changes::names(question))?;
        if !path.starts_with(self.root) {
            return Err(refused(question, &path));
        }
        match self.locate(question, path)? {
            Located::Local { path, object } => Ok((path, object)),
            Located::External(path) => Err(refused(question, &path)),
        }
    }

    fn link(
        &mut self,
        question: &Question,
        source: &std::path::Path,
        dest: &std::path::Path,
        source_kind: Object,
        dest_kind: Object,
    ) -> Result<(), Refusal> {
        if !matches!(source_kind, Object::Found(Kind::File))
            || !matches!(dest_kind, Object::Missing)
        {
            return Err(refused(question, source));
        }
        let made = self.nodes[source].made.clone();
        self.replace(question, dest, made)
    }

    fn rename(
        &mut self,
        question: &Question,
        source: &std::path::Path,
        dest: &std::path::Path,
        source_kind: Object,
        dest_kind: Object,
    ) -> Result<(), Refusal> {
        if !matches!(source_kind, Object::Found(Kind::File | Kind::Link))
            || !matches!(
                dest_kind,
                Object::Missing | Object::Found(Kind::File | Kind::Link)
            )
            || !matches!(question.flags.as_str(), "" | "RENAME_NOREPLACE")
        {
            return Err(refused(question, source));
        }
        let moved = self.nodes[source].made.clone();
        let replaced = self.nodes[dest].made.as_ref();
        if source == dest
            || matches!((&moved, replaced), (Some(Made::File(left)), Some(Made::File(right))) if left == right)
        {
            return Ok(());
        }
        if replaced.is_some() && question.flag("RENAME_NOREPLACE") {
            return Err(refused(question, dest));
        }
        self.replace(question, source, None)?;
        self.replace(question, dest, moved)
    }
}
