//! Question paths retain the exact Unix bytes on the anonymous worker descriptor.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

pub fn serialize<S: Serializer>(path: &Path, out: S) -> Result<S::Ok, S::Error> {
    match path.to_str() {
        Some(text) => text.serialize(out),
        None => path.as_os_str().as_bytes().serialize(out),
    }
}

pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<PathBuf, D::Error> {
    PathValue::deserialize(input).map(PathBuf::from)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PathValue {
    Text(String),
    Bytes(Vec<u8>),
}

impl From<PathValue> for PathBuf {
    fn from(value: PathValue) -> Self {
        match value {
            PathValue::Text(text) => Self::from(text),
            PathValue::Bytes(bytes) => Self::from(OsString::from_vec(bytes)),
        }
    }
}

struct PathRef<'a>(&'a Path);

impl Serialize for PathRef<'_> {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        serialize(self.0, out)
    }
}

pub mod option {
    use super::*;

    pub fn serialize<S: Serializer>(path: &Option<PathBuf>, out: S) -> Result<S::Ok, S::Error> {
        path.as_deref().map(PathRef).serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Option<PathBuf>, D::Error> {
        Option::<PathValue>::deserialize(input).map(|path| path.map(PathBuf::from))
    }
}

pub mod list {
    use super::*;

    pub fn serialize<S: Serializer>(paths: &[PathBuf], out: S) -> Result<S::Ok, S::Error> {
        out.collect_seq(paths.iter().map(|path| PathRef(path)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<PathBuf>, D::Error> {
        Vec::<PathValue>::deserialize(input)
            .map(|paths| paths.into_iter().map(PathBuf::from).collect())
    }
}

pub mod map {
    use super::*;
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(
        paths: &BTreeMap<u64, PathBuf>,
        out: S,
    ) -> Result<S::Ok, S::Error> {
        out.collect_map(paths.iter().map(|(order, path)| (order, PathRef(path))))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        input: D,
    ) -> Result<BTreeMap<u64, PathBuf>, D::Error> {
        let paths = BTreeMap::<u64, PathValue>::deserialize(input)?;
        Ok(paths
            .into_iter()
            .map(|(order, path)| (order, path.into()))
            .collect())
    }
}
