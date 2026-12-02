//! A compressed binary Merkle tree keyed by the hash of each normalized relative source path.
//! The shape and digest depend on membership and content, not the order of edits.

use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};

type Hash = [u8; 32];

#[derive(Default)]
pub(super) struct DigestIndex(Option<Box<Node>>);

struct Node {
    digest: Hash,
    kind: Kind,
}

enum Kind {
    Leaf {
        key: Hash,
        path: PathBuf,
    },
    Fork {
        pivot: u16,
        left: Box<Node>,
        right: Box<Node>,
    },
}

impl DigestIndex {
    pub fn digest(&self) -> Hash {
        self.0
            .as_ref()
            .map_or_else(|| hash(b"empty", &[]), |node| node.digest)
    }

    pub fn put(&mut self, path: &Path, facts: &Hash) -> io::Result<()> {
        let key = hash(b"path", &[path.as_os_str().as_encoded_bytes()]);
        let leaf = Box::new(Node {
            digest: hash(b"leaf", &[&key, facts]),
            kind: Kind::Leaf {
                key,
                path: path.to_owned(),
            },
        });
        self.0 = Some(match self.0.take() {
            Some(tree) => tree.insert(leaf)?,
            None => leaf,
        });
        Ok(())
    }

    pub fn remove(&mut self, path: &Path) -> io::Result<()> {
        let key = hash(b"path", &[path.as_os_str().as_encoded_bytes()]);
        let root = self.0.take().ok_or_else(stale)?;
        self.0 = (*root).remove(&key, path)?;
        Ok(())
    }
}

impl Node {
    fn key(&self) -> &Hash {
        match &self.kind {
            Kind::Leaf { key, .. } => key,
            Kind::Fork { left, .. } => left.key(),
        }
    }

    fn insert(self: Box<Self>, leaf: Box<Self>) -> io::Result<Box<Self>> {
        let leaf_key = *leaf.key();
        let different = differing_bit(self.key(), &leaf_key);
        match self.kind {
            Kind::Fork { pivot, left, right } if different >= pivot => {
                if bit(&leaf_key, pivot) {
                    Ok(fork(pivot, left, right.insert(leaf)?))
                } else {
                    Ok(fork(pivot, left.insert(leaf)?, right))
                }
            }
            Kind::Leaf { ref path, .. } if different == 256 => {
                if matches!(&leaf.kind, Kind::Leaf { path: incoming, .. } if incoming == path) {
                    Ok(leaf)
                } else {
                    Err(stale())
                }
            }
            _ if bit(&leaf_key, different) => Ok(fork(different, self, leaf)),
            _ => Ok(fork(different, leaf, self)),
        }
    }

    fn remove(self, key: &Hash, path: &Path) -> io::Result<Option<Box<Self>>> {
        match self.kind {
            Kind::Leaf {
                key: found,
                path: found_path,
            } => {
                if found == *key && found_path == path {
                    Ok(None)
                } else {
                    Err(stale())
                }
            }
            Kind::Fork { pivot, left, right } => {
                if bit(key, pivot) {
                    Ok(Some(match (*right).remove(key, path)? {
                        Some(right) => fork(pivot, left, right),
                        None => left,
                    }))
                } else {
                    Ok(Some(match (*left).remove(key, path)? {
                        Some(left) => fork(pivot, left, right),
                        None => right,
                    }))
                }
            }
        }
    }
}

fn fork(pivot: u16, left: Box<Node>, right: Box<Node>) -> Box<Node> {
    Box::new(Node {
        digest: hash(
            b"fork",
            &[&pivot.to_be_bytes(), &left.digest, &right.digest],
        ),
        kind: Kind::Fork { pivot, left, right },
    })
}

fn differing_bit(a: &Hash, b: &Hash) -> u16 {
    a.iter()
        .zip(b)
        .enumerate()
        .find_map(|(i, (&a, &b))| (a != b).then(|| (i * 8) as u16 + (a ^ b).leading_zeros() as u16))
        .unwrap_or(256)
}

fn bit(key: &Hash, index: u16) -> bool {
    key[usize::from(index / 8)] & (0x80 >> (index % 8)) != 0
}

pub(super) fn hash(kind: &[u8], fields: &[&[u8]]) -> Hash {
    let mut sha = Sha256::new();
    sha.update(b"fast-gate-source-merkle-v2\0");
    sha.update(kind);
    for field in fields {
        sha.update(field);
    }
    sha.finalize().into()
}

fn stale() -> io::Error {
    rustix::io::Errno::STALE.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_match_a_cold_build_across_edit_remove_and_reinsert() {
        let mut live = DigestIndex::default();
        for name in ["a/1", "a/2", "b/1", "b/2", "c/1", "c/2"] {
            live.put(Path::new(name), &[1; 32]).unwrap();
        }
        live.put(Path::new("a/2"), &[2; 32]).unwrap();
        live.remove(Path::new("c/1")).unwrap();
        live.put(Path::new("a/3"), &[3; 32]).unwrap();
        let mut cold = DigestIndex::default();
        for (name, byte) in [
            ("c/2", 1),
            ("b/2", 1),
            ("b/1", 1),
            ("a/3", 3),
            ("a/2", 2),
            ("a/1", 1),
        ] {
            cold.put(Path::new(name), &[byte; 32]).unwrap();
        }
        assert_eq!(live.digest(), cold.digest());
        live.put(Path::new("a/2"), &[1; 32]).unwrap();
        assert_ne!(live.digest(), cold.digest());
    }
}
