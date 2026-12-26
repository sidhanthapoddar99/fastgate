//! The bytes that stand for a work and for the scope of its failures.

use super::numbers::Kind;
use crate::key::feed;
use crate::ordinary::{Results, VerdictKey};
use fastgate_graph::{NewName, Print};
use sha2::{Digest, Sha256};

/// Raise it when the same key says something else than before, or when a result is judged another
/// way.
const VERSION: u32 = 1;

/// A target or a check, as the graph names it, with what a failure of it counts for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    pub(super) kind: Kind,
    pub(super) name: String,
    pub(super) print: Print,
}

/// A work, as the graph knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub(super) scope: Scope,
    pub(super) print: Print,
}

impl Scope {
    /// A program has its own failure scope but shares its target's withdrawals.
    pub(super) fn owner(&self) -> NewName {
        if self.is_program() {
            let (target, _) = self.name.split_once('\0').expect("a program has a target");
            new_name(Kind::Test, target.as_bytes())
        } else {
            new_name(self.kind, self.name.as_bytes())
        }
    }

    /// Whether this scope belongs to a single test program rather than a whole target or check.
    pub fn is_program(&self) -> bool {
        self.kind == Kind::Program
    }
}

impl Work {
    /// Bind a checkout-specific result to the scope invalidated by its next start.
    pub fn in_own_scope(mut self) -> Self {
        let mut hash = Sha256::new();
        feed(&mut hash, b"checkout scope", &self.scope.print.0);
        feed(&mut hash, b"work", &self.print.0);
        self.print = print_of(hash);
        self
    }

    /// What the graph finds the work by.
    pub fn print(&self) -> Print {
        self.print
    }

    /// What a failure of this work counts for.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
}

impl Results {
    /// The work of a target, or of a `check` of a tool, that `key` holds and whose failures `failed`
    /// remembers. Neither key names a filter or a build, because both are asked beside the work.
    /// Every part of a key is hashed already, so no file is read or hashed again.
    pub fn graph_work(&self, check: bool, key: &VerdictKey, failed: &VerdictKey) -> Work {
        let scope = self.graph_scope(check, failed);
        Work {
            print: self.graph_key(b"work", scope.kind, key),
            scope,
        }
    }

    /// What a failure under `failed` counts for.
    pub fn graph_scope(&self, check: bool, failed: &VerdictKey) -> Scope {
        let kind = Kind::of(check);
        Scope {
            kind,
            name: failed.target().to_owned(),
            print: self.graph_key(b"scope", kind, failed),
        }
    }

    /// The work of one test program under `target`, whose key is `digest` and whose failures count
    /// for `(target, case_id)`.
    pub fn graph_program_work(&self, target: &str, case_id: &str, digest: &[u8; 32]) -> Work {
        let scope = self.graph_program_scope(target, case_id);
        let mut hash = Sha256::new();
        feed(&mut hash, b"program work by target", &VERSION.to_le_bytes());
        feed(&mut hash, b"kind", &[Kind::Program as u8]);
        feed(&mut hash, b"target", target.as_bytes());
        feed(&mut hash, b"case", case_id.as_bytes());
        feed(&mut hash, b"digest", digest);
        Work {
            print: first_half(&self.keys.for_graph(&hash.finalize().into())),
            scope,
        }
    }

    /// What a failure of the test program `case_id` under `target` counts for.
    pub fn graph_program_scope(&self, target: &str, case_id: &str) -> Scope {
        let mut hash = Sha256::new();
        feed(&mut hash, b"program scope", &VERSION.to_le_bytes());
        feed(&mut hash, b"kind", &[Kind::Program as u8]);
        feed(&mut hash, b"target", target.as_bytes());
        feed(&mut hash, b"case", case_id.as_bytes());
        Scope {
            kind: Kind::Program,
            name: format!("{target}\0{case_id}"),
            print: first_half(&self.keys.for_graph(&hash.finalize().into())),
        }
    }

    fn graph_key(&self, word: &[u8], kind: Kind, key: &VerdictKey) -> Print {
        let mut hash = Sha256::new();
        feed(&mut hash, word, &VERSION.to_le_bytes());
        feed(&mut hash, b"kind", &[kind as u8]);
        key.feed_whole(&mut hash);
        first_half(&self.keys.for_graph(&hash.finalize().into()))
    }
}

/// The name of a thing, with the print of its kind and text together.
pub(super) fn new_name(kind: Kind, text: &[u8]) -> NewName {
    let mut hash = Sha256::new();
    feed(&mut hash, b"kind", &[kind as u8]);
    feed(&mut hash, b"text", text);
    NewName {
        kind: kind as u8,
        print: print_of(hash),
        text: text.to_vec(),
    }
}

pub(super) fn print_of(hash: Sha256) -> Print {
    first_half(&hash.finalize().into())
}

pub(super) fn first_half(digest: &[u8; 32]) -> Print {
    Print(*digest.first_chunk().expect("a digest has 16 bytes"))
}

/// What stands for a run in the graph.
#[derive(Debug, Clone, Copy)]
pub struct RunNumbers {
    /// Its results bear this one.
    pub(super) run: u64,
    /// Its attempts bear that of the run that holds the share of the machine: its own, or that of the
    /// gate that it works for. Once that one is gone, so is every process below it.
    pub(super) holder: u64,
}

impl RunNumbers {
    pub fn new(run: &str, holder: &str) -> Self {
        Self {
            run: run_number(run),
            holder: run_number(holder),
        }
    }
}

/// The number of the run `id`.
pub fn run_number(id: &str) -> u64 {
    let digest = Sha256::digest(id.as_bytes());
    u64::from_be_bytes(*digest.first_chunk().expect("a digest has 8 bytes"))
}
