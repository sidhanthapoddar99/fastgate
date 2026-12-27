//! How a record holds many paths: as one text. The record of a block that reads a whole project has
//! thousands, and each run reads it. No path has a zero in it, so that ends each one.

use fastgate_base::hex;
use serde::{Deserialize, Deserializer, Serializer, de, ser};
use std::path::{Path, PathBuf};

const END: char = '\0';

fn text<E: ser::Error>(path: &Path) -> Result<&str, E> {
    path.to_str().ok_or_else(|| E::custom("a path is no text"))
}

fn each(all: &str) -> impl Iterator<Item = &str> {
    all.split_terminator(END)
}

/// A digest, and the path that it belongs to.
fn pair<E: de::Error>(entry: &str) -> Result<(&str, &str), E> {
    let pair = entry.split_once(' ');
    pair.ok_or_else(|| E::custom("a path has no digest"))
}

pub(in crate::recipes) mod paths {
    use super::*;
    use std::collections::BTreeSet;

    pub(in crate::recipes) fn serialize<S: Serializer>(
        paths: &BTreeSet<PathBuf>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        let mut all = String::new();
        for path in paths {
            all.push_str(text(path)?);
            all.push(END);
        }
        to.serialize_str(&all)
    }

    pub(in crate::recipes) fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<BTreeSet<PathBuf>, D::Error> {
        let all = String::deserialize(from)?;
        Ok(each(&all).map(PathBuf::from).collect())
    }
}

pub(in crate::recipes) mod digests {
    use super::*;
    use std::collections::BTreeMap;

    pub(in crate::recipes) fn serialize<S: Serializer>(
        files: &BTreeMap<String, String>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        let mut all = String::new();
        for (path, digest) in files {
            all.extend([digest, " ", path]);
            all.push(END);
        }
        to.serialize_str(&all)
    }

    pub(in crate::recipes) fn deserialize<
        'de,
        D: Deserializer<'de>,
        T: From<BTreeMap<String, String>>,
    >(
        from: D,
    ) -> Result<T, D::Error> {
        let all = String::deserialize(from)?;
        let entry = |entry| pair(entry).map(|(digest, path)| (path.to_owned(), digest.to_owned()));
        each(&all)
            .map(entry)
            .collect::<Result<BTreeMap<_, _>, _>>()
            .map(T::from)
    }
}

/// The stamps that hold no more than the digest of a content, and beside them the others.
pub(in crate::recipes) mod stamps {
    use super::*;
    use fastgate_cache::input::{InputKind, InputStamp};
    use serde::Serialize;

    pub(in crate::recipes) fn serialize<S: Serializer>(
        stamps: &[InputStamp],
        to: S,
    ) -> Result<S::Ok, S::Error> {
        let (mut all, mut others) = (String::new(), Vec::new());
        for stamp in stamps {
            let (path, kind) = stamp.key();
            if kind != InputKind::Content || stamp.vouches() {
                others.push(stamp);
                continue;
            }
            all.extend([&hex::encode(stamp.digest()), " ", text(path)?]);
            all.push(END);
        }
        (all, others).serialize(to)
    }

    pub(in crate::recipes) fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Vec<InputStamp>, D::Error> {
        let (all, others) = <(String, Vec<InputStamp>)>::deserialize(from)?;
        let entry = |entry| {
            let (digest, path) = pair(entry)?;
            let digest =
                hex::decode32(digest).ok_or_else(|| de::Error::custom("a digest is not whole"))?;
            Ok(InputStamp::of_content(path.into(), digest))
        };
        let stamps = each(&all).map(entry);
        stamps.chain(others.into_iter().map(Ok)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Files, Record};
    use fastgate_cache::input::{InputKind, InputStamp};
    use std::path::Path;

    #[test]
    fn a_record_gives_back_every_name_that_a_path_can_have() {
        let names = ["a b/c d", "line\nbreak", "ü ", "plain"];
        let digest = "ab".repeat(32);
        let made = names.map(|name| (name.to_owned(), digest.clone()));
        let sealed = |name: &str| InputStamp::of_content(name.into(), [7; 32]);
        let record = Record {
            inputs: names.map(sealed).into(),
            made: Files {
                each: made.into(),
                ..Files::default()
            },
            ..Record::default()
        };
        let text = serde_json::to_vec(&record).unwrap();
        let back: Record = serde_json::from_slice(&text).unwrap();
        assert_eq!(back.made, record.made);
        let keys = back.inputs.iter().map(InputStamp::key);
        assert!(keys.eq(names.map(|name| (Path::new(name), InputKind::Content))));
        assert!(back.inputs.iter().all(|stamp| *stamp.digest() == [7; 32]));
        let empty = serde_json::to_vec(&Record::default()).unwrap();
        let empty: Record = serde_json::from_slice(&empty).unwrap();
        assert!(empty.inputs.is_empty() && empty.made.each.is_empty());
    }
}
