//! What a run found for a work that no file holds: versions of tools, images, what stands for a
//! service. The key of the work has hashed all of it, so a fact here only says which of them moved.

use super::super::work::first_half;
use crate::ordinary::{Results, text_digest};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// The facts of one work, each by its name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Facts(pub(in crate::graph) BTreeMap<String, Fact>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::graph) enum Fact {
    Is(String),
    /// Stands for a value that may hold a secret.
    Print(String),
    Resource {
        /// What the key of the work holds of it.
        key: String,
        /// Stands for what its own command said that it is, such as the ID of an image.
        #[serde(skip_serializing_if = "Option::is_none")]
        identity: Option<String>,
        /// Stands for its description in the config, with the memory that it may take.
        settings: String,
        /// Whether other targets of the run used the same copy.
        shared: bool,
    },
}

/// A fact as a run knows it.
#[derive(Debug, Clone, Copy)]
pub enum RunFact<'v> {
    /// Anybody may read it, such as the ID of an image.
    Open(&'v str),
    Private(&'v str),
    Resource {
        /// What the key of the work holds of it, which tells nobody what it was made from.
        key: &'v str,
        identity: Option<&'v str>,
        settings: &'v str,
        shared: bool,
    },
}

impl Results {
    /// Stands for `text` in the graph, where nobody may read what can hold a secret.
    pub fn graph_print(&self, text: impl AsRef<[u8]>) -> String {
        let digest = Sha256::digest(text);
        format!("{:?}", first_half(&self.keys.for_graph(&digest.into())))
    }

    /// The facts `all` of a work in the checkout at `root`. Another worktree says the same of the
    /// same value.
    pub fn graph_facts<'v>(
        &self,
        root: &Path,
        all: impl IntoIterator<Item = (&'v str, RunFact<'v>)>,
    ) -> Facts {
        let print = |value: &str| self.graph_print(text_digest(value, root));
        let fact = |known| match known {
            RunFact::Open(value) => Fact::Is(value.to_owned()),
            RunFact::Private(value) => Fact::Print(print(value)),
            RunFact::Resource {
                key,
                identity,
                settings,
                shared,
            } => Fact::Resource {
                key: key.to_owned(),
                identity: identity.map(print),
                settings: print(settings),
                shared,
            },
        };
        let all = all.into_iter();
        Facts(all.map(|(name, it)| (name.to_owned(), fact(it))).collect())
    }
}
