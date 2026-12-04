//! Labels: a root and a relative path under it. No label names a worktree, so equal answers give
//! equal keys in any checkout.

use crate::{Error, MAX_DEPTH, Result};
use std::fmt;

/// The longest name a Linux file system allows.
pub const MAX_NAME: usize = 255;

/// One path component: 1 to 255 bytes, not `.` or `..`, with no NUL and no slash.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(Box<[u8]>);

impl Name {
    pub fn new(bytes: &[u8]) -> Result<Self> {
        let valid = !bytes.is_empty()
            && bytes.len() <= MAX_NAME
            && bytes != b"."
            && bytes != b".."
            && !bytes.iter().any(|&b| b == 0 || b == b'/');
        if valid {
            Ok(Self(bytes.into()))
        } else {
            Err(Error::BadName)
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(&self.0))
    }
}

/// The name of a tool or of a build lane: 1 to 64 bytes of ASCII letters, digits, `.`, `_`, `+`
/// and `-`, so a root's class spells it unambiguously.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Ident(Box<str>);

impl Ident {
    fn new(text: &str) -> Result<Self> {
        let valid = (1..=64).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b));
        if valid {
            Ok(Self(text.into()))
        } else {
            Err(Error::BadRoot)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How many directories above the checkout an `up` root is: 1 to 64. Only [`Root::up`] builds
/// one, so no root can name the checkout itself or a count its class could not be read back from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Steps(u8);

impl Steps {
    pub fn get(self) -> u8 {
        self.0
    }
}

/// Where a label's path starts. The variant order is part of the format: roots are hashed in it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Root {
    /// The worktree.
    Checkout,
    /// The directory this many steps above the checkout, which resolvers such as Node's module
    /// search walk into. A step count, never a path, so the label names no worktree.
    Up(Steps),
    /// A verified tool installation.
    Tool(Ident),
    /// The rest of the account's home.
    Home,
    /// Everything else, from `/`.
    Host,
    /// The built outputs of a build lane.
    Artifact(Ident),
    /// The run's verified private temporary directory.
    Scratch,
}

impl Root {
    /// The directory `steps` above the checkout, 1 to 64.
    pub fn up(steps: usize) -> Result<Self> {
        match u8::try_from(steps) {
            Ok(steps @ 1..=64) => Ok(Self::Up(Steps(steps))),
            _ => Err(Error::BadRoot),
        }
    }

    pub fn tool(name: &str) -> Result<Self> {
        Ok(Self::Tool(Ident::new(name)?))
    }

    pub fn artifact(lane: &str) -> Result<Self> {
        Ok(Self::Artifact(Ident::new(lane)?))
    }

    /// The root's class as the format spells it: `checkout`, `up:<n>`, `tool:<name>`, `home`,
    /// `host`, `artifact:<lane>` or `scratch`.
    pub fn class(&self) -> String {
        match self {
            Self::Checkout => "checkout".into(),
            Self::Up(steps) => format!("up:{}", steps.get()),
            Self::Tool(name) => format!("tool:{}", name.as_str()),
            Self::Home => "home".into(),
            Self::Host => "host".into(),
            Self::Artifact(lane) => format!("artifact:{}", lane.as_str()),
            Self::Scratch => "scratch".into(),
        }
    }

    /// Reads a class back. Only the spelling [`Root::class`] gives is accepted.
    pub fn parse(class: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(class).map_err(|_| Error::BadRoot)?;
        let root = match text.split_once(':') {
            None if text == "checkout" => Self::Checkout,
            None if text == "home" => Self::Home,
            None if text == "host" => Self::Host,
            None if text == "scratch" => Self::Scratch,
            Some(("up", steps)) => Self::up(steps.parse().map_err(|_| Error::BadRoot)?)?,
            Some(("tool", name)) => Self::tool(name)?,
            Some(("artifact", lane)) => Self::artifact(lane)?,
            _ => return Err(Error::BadRoot),
        };
        if root.class() == text {
            Ok(root)
        } else {
            Err(Error::BadRoot)
        }
    }
}

/// A root and a path of at most 64 names under it. An empty path is the root itself.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label {
    root: Root,
    names: Vec<Name>,
}

impl Label {
    /// `path` is relative, its names joined by single slashes; empty means the root itself.
    pub fn new(root: Root, path: &[u8]) -> Result<Self> {
        let names = if path.is_empty() {
            Vec::new()
        } else {
            path.split(|&b| b == b'/')
                .map(Name::new)
                .collect::<Result<Vec<_>>>()?
        };
        Self::from_names(root, names)
    }

    pub fn from_names(root: Root, names: Vec<Name>) -> Result<Self> {
        if names.len() > MAX_DEPTH {
            return Err(Error::TooDeep);
        }
        Ok(Self { root, names })
    }

    pub fn root(&self) -> &Root {
        &self.root
    }

    pub fn names(&self) -> &[Name] {
        &self.names
    }

    /// The relative path, its names joined by slashes.
    pub fn path(&self) -> Vec<u8> {
        self.names.join(&b'/')
    }
}

impl std::borrow::Borrow<[u8]> for Name {
    fn borrow(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.root.class())?;
        for name in &self.names {
            write!(f, "/{}", String::from_utf8_lossy(name.as_bytes()))?;
        }
        Ok(())
    }
}

impl fmt::Debug for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Label({self})")
    }
}
