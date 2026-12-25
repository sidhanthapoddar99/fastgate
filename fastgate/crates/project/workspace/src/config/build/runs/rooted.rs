//! The checkout's own path in the words of a command. A child gets the path, and a key holds the
//! config's text, so a pass counts in every worktree.

use super::RunKind;
use crate::config::ROOT_WORD;
use crate::config::keys::target::TargetDef;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

impl RunKind {
    /// The words that can name the checkout: a command's, and those that a test tool gets.
    fn words_mut(&mut self) -> Option<&mut Vec<String>> {
        match self {
            Self::Command { argv, .. } => Some(argv),
            Self::PerFile(per_file) => Some(&mut per_file.argv),
            Self::Rust(rust) => Some(&mut rust.flags),
            Self::Suite(suite) => Some(&mut suite.args),
            Self::Go(_) | Self::Parts(_) => None,
        }
    }

    /// The same with the path of the checkout in place of its word.
    pub(super) fn rooted(mut self, root: &str) -> Self {
        for word in self.words_mut().into_iter().flatten() {
            if word.contains(ROOT_WORD) {
                *word = word.replace(ROOT_WORD, root);
            }
        }
        self
    }

    /// The same with the words as `def`, the config's own text, has them. A word that is another one
    /// by now stays.
    pub fn written(&self, def: &TargetDef, root: &Path) -> Cow<'_, Self> {
        let command = def.command.iter().flat_map(|words| &words.value);
        let per_file = def
            .per_file
            .iter()
            .flat_map(|each| &each.value.command.value);
        let words = command.chain(per_file);
        let words = words.chain(def.args.iter().map(|word| &word.value));
        let named: Vec<_> = words.filter(|word| word.contains(ROOT_WORD)).collect();
        if named.is_empty() {
            return Cow::Borrowed(self);
        }
        let root = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_owned());
        let Some(root) = root.to_str() else {
            return Cow::Borrowed(self);
        };
        let texts = named
            .into_iter()
            .map(|text| (text.replace(ROOT_WORD, root), text));
        let texts: HashMap<String, &String> = texts.collect();
        let mut kind = self.clone();
        for word in kind.words_mut().into_iter().flatten() {
            if let Some(text) = texts.get(word) {
                word.clone_from(text);
            }
        }
        Cow::Owned(kind)
    }
}
