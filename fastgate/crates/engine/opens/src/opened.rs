//! What a recorder saw, and the form in which a helper process hands it on.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// What a program found at one path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Seen {
    /// Something was there, whatever it was. The program may have read it.
    There(String),
    /// Nothing was there.
    Missing(String),
    /// A folder, whose names the program could list.
    Names(String),
}

/// All that one program and everything it started opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opened {
    pub seen: BTreeSet<Seen>,
    /// Why `seen` may lack something, so that nothing may rest on it.
    pub unsure: Option<String>,
}

/// Whose files a record is about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// The checkout. A program that writes there leaves something that a later one may read.
    pub root: PathBuf,
    /// The folder that the run made for this program alone. What happens there is left out.
    pub own: PathBuf,
    /// Folders that the run made for all its programs. What one finds there, another one left.
    pub shared: Vec<PathBuf>,
}

impl Scope {
    /// The scope without any shared folder that holds the checkout, whose files are no leftovers.
    pub fn new(root: &Path, own: &Path, shared: impl IntoIterator<Item = PathBuf>) -> Self {
        let shared = shared.into_iter();
        Self {
            root: root.into(),
            own: own.into(),
            shared: shared.filter(|shared| !root.starts_with(shared)).collect(),
        }
    }
}

impl Opened {
    /// One line for each path and for the doubt. A path cannot hold a NUL byte, so that ends a line.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut line = |kind: char, text: &str| {
            bytes.push(kind as u8);
            bytes.extend(text.bytes().filter(|byte| *byte != 0));
            bytes.push(0);
        };
        for seen in &self.seen {
            match seen {
                Seen::There(path) => line('t', path),
                Seen::Missing(path) => line('m', path),
                Seen::Names(path) => line('n', path),
            }
        }
        if let Some(why) = &self.unsure {
            line('u', why);
        }
        line('.', "");
        bytes
    }

    /// Reads what [`Opened::encode`] wrote. A text that was cut short is an error.
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let broken = || io::Error::other("the record of the opened files is broken");
        let text = std::str::from_utf8(bytes).map_err(|_| broken())?;
        let lines = text.strip_suffix(".\0").ok_or_else(broken)?;
        let mut opened = Self::default();
        for line in lines.split_terminator('\0') {
            let (kind, text) = line.split_at_checked(1).ok_or_else(broken)?;
            let text = text.to_owned();
            match kind {
                "t" => drop(opened.seen.insert(Seen::There(text))),
                "m" => drop(opened.seen.insert(Seen::Missing(text))),
                "n" => drop(opened.seen.insert(Seen::Names(text))),
                "u" => opened.unsure = Some(text),
                _ => return Err(broken()),
            }
        }
        Ok(opened)
    }

    #[cfg(any(
        test,
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn doubt(&mut self, why: impl Into<String>) {
        self.unsure.get_or_insert_with(|| why.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_back_whole_and_a_cut_one_never_does() {
        let opened = Opened {
            seen: [
                Seen::There("/a b".into()),
                Seen::Missing("/nö\nline".into()),
                Seen::Names("/".into()),
            ]
            .into(),
            unsure: Some("it uses the network".into()),
        };
        let bytes = opened.encode();
        assert_eq!(Opened::decode(&bytes).unwrap(), opened);
        for end in 0..bytes.len() {
            assert!(Opened::decode(&bytes[..end]).is_err(), "cut at {end}");
        }
        let empty = Opened::default();
        assert_eq!(Opened::decode(&empty.encode()).unwrap(), empty);
    }

    #[test]
    fn a_folder_that_holds_the_checkout_is_not_shared() {
        let shared = ["/tmp".into(), "/tmp/b".into()];
        let scope = Scope::new(Path::new("/tmp/a/repo"), Path::new("/run/1"), shared);
        assert_eq!(scope.shared, [PathBuf::from("/tmp/b")]);
    }
}
