//! The workspace members come from Cargo's local metadata. Its lockfile also
//! names registry and Git dependencies that a bare package selector can match.

use fastgate_workspace::config::RustBuild;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Lockfile {
    #[serde(default)]
    package: Vec<LockPackage>,
}

#[derive(Deserialize)]
struct LockPackage {
    name: String,
    version: String,
}

pub(crate) fn packages(text: &str) -> Option<Vec<(String, String)>> {
    let lock = toml::from_str::<Lockfile>(text).ok()?;
    Some(
        lock.package
            .into_iter()
            .map(|p| (p.name, p.version))
            .collect(),
    )
}

pub(crate) enum LockRead {
    Loaded(Vec<(String, String)>),
    Missing(PathBuf),
    Broken(PathBuf),
}

impl LockRead {
    pub(crate) fn packages(&self) -> Option<&[(String, String)]> {
        match self {
            Self::Loaded(pkgs) => Some(pkgs),
            Self::Missing(_) | Self::Broken(_) => None,
        }
    }
}

pub(crate) fn read_workspace_lock(start_dir: &Path, stop_root: &Path) -> LockRead {
    let mut dir = start_dir;
    loop {
        let candidate = dir.join("Cargo.lock");
        if candidate.is_file() {
            return std::fs::read_to_string(&candidate)
                .ok()
                .and_then(|text| packages(&text))
                .map_or(LockRead::Broken(candidate), LockRead::Loaded);
        }
        if dir == stop_root {
            return LockRead::Missing(start_dir.join("Cargo.lock"));
        }
        let Some(parent) = dir.parent() else {
            return LockRead::Missing(start_dir.join("Cargo.lock"));
        };
        dir = parent;
    }
}

impl super::runner::Metadata {
    pub(crate) fn locked(&self, root: &Path) -> Option<&[(String, String)]> {
        self.lock
            .get_or_init(|| read_workspace_lock(&self.workspace_root, root))
            .packages()
    }
}

/// Only change the words sent to Cargo. Keep the configured selector everywhere
/// else, including pass keys. If the lock is unreadable Cargo still judges --locked.
pub(crate) fn qualify<'a, 'm>(
    words: &'a [String],
    members: impl Iterator<Item = (&'m str, &'m str, &'m str)>,
    locked: &[(String, String)],
) -> Cow<'a, [String]> {
    let mut packages: HashMap<_, _> = members
        .map(|(name, version, id)| (name, (version, id, 0)))
        .collect();
    for (name, version) in locked {
        if let Some((own, _, count)) = packages.get_mut(name.as_str())
            && *own == version
        {
            *count += 1;
        }
    }
    let resolve = |spec: &str| {
        let (name, _) = RustBuild::package_spec(spec);
        let &(version, id, count) = packages.get(name)?;
        (count > 1 && RustBuild::selects_package(spec, name, version)).then_some(id)
    };
    let mut command = Cow::Borrowed(words);
    let mut args = words.iter().take_while(|s| *s != "--").enumerate();
    while let Some((index, arg)) = args.next() {
        if arg == "-p" {
            if let Some((i, spec)) = args.next()
                && let Some(id) = resolve(spec)
            {
                command.to_mut()[i] = id.to_owned();
            }
        } else if let Some(id) = arg.strip_prefix("--package=").and_then(resolve) {
            command.to_mut()[index] = format!("--package={id}");
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_ambiguous_workspace_selector_is_qualified() {
        let locked = [
            ("a", "1.2.3"),
            ("b", "1.0.0"),
            ("b", "2.0.0"),
            ("a", "1.2.3"),
        ];
        let locked = locked.map(|(n, v)| (n.to_owned(), v.to_owned()));
        let members = [("a", "1.2.3", "local-a"), ("b", "1.0.0", "local-b")];
        let words = ["-p", "b", "-p", "a@1.3", "--", "-p", "a"].map(str::to_owned);
        let ordinary = qualify(&words, members.into_iter(), &locked);
        assert!(matches!(ordinary, Cow::Borrowed(_)));
        let args = ["-p", "a@1.2", "--package=a", "--", "-p", "a"].map(str::to_owned);
        let qualified = qualify(&args, members.into_iter(), &locked);
        assert_eq!(
            &*qualified,
            ["-p", "local-a", "--package=local-a", "--", "-p", "a"]
        );
        assert_eq!(args[1], "a@1.2");
    }
}
