//! Between a path through a build folder's link and the same path in the checkout.

use std::path::{Path, PathBuf};

/// The name of the link to the checkout, in the build folder beside `build`. Nothing else has it,
/// so text that holds it names a source file.
pub(crate) const LINK: &str = "fastgate-checkout";

/// What ends a path in the text of a compiler, a linker or a report.
const ENDS: [char; 14] = [
    ' ', '\t', '\n', '\r', '"', '\'', '`', '(', ')', '<', '>', ',', ';', '&',
];

/// One build folder's view of its checkout.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    /// The folder of one checkout's build, which holds the link and `build`.
    dir: PathBuf,
    /// The folder of every build of the project.
    all: String,
    checkout: String,
}

impl Place {
    /// `None` for a path that is no text.
    pub(crate) fn new(dir: &Path, checkout: &Path) -> Option<Self> {
        Some(Self {
            dir: dir.to_owned(),
            all: format!("{}/", dir.parent()?.to_str()?),
            checkout: checkout.to_str()?.to_owned(),
        })
    }

    /// `text` with each path through the link, of this build folder or of the one that a shared
    /// object was made in, as the path in this checkout.
    pub(crate) fn real(&self, text: &str) -> String {
        let mut real = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(LINK) {
            let (before, after) = rest.split_at(at);
            let after = &after[LINK.len()..];
            let whole =
                after.is_empty() || after.starts_with(['/', ':']) || after.starts_with(ENDS);
            match self.start(before).filter(|_| whole) {
                Some(start) => real.extend([&before[..start], &self.checkout]),
                None => real.extend([before, LINK]),
            }
            rest = after;
        }
        real.push_str(rest);
        real
    }

    /// Where the path that ends with `before` and goes through the link starts in it.
    fn start(&self, before: &str) -> Option<usize> {
        let word = before.rfind(ENDS).map_or(0, |at| at + 1);
        if let Some(at) = before[word..].find(&self.all) {
            return Some(word + at);
        }
        let mut start = before.len();
        while before[..start].ends_with("../") {
            start -= 3;
        }
        (start < before.len()).then_some(start)
    }

    /// A compiler's list of the files it read, written for a build tool, with the files of the
    /// checkout by their own paths. `cwd` is the folder the compiler ran in.
    ///
    /// `fastgate __compile` makes each path below the build folder relative to `cwd`. Ninja and fastgate read such
    /// a path from the top of the build, where Ninja starts every compiler and Make does not.
    pub(crate) fn listed(&self, list: &str, cwd: &Path) -> String {
        let mut listed = String::with_capacity(list.len());
        let mut path = String::new();
        let mut letters = list.chars().peekable();
        // What comes before the first colon is the object, by the build tool's own name.
        let mut object = true;
        while let Some(letter) = letters.next() {
            match letter {
                '\\' if letters
                    .peek()
                    .is_some_and(|next| !next.is_whitespace() || *next == ' ') =>
                {
                    path.push(letter);
                    path.extend(letters.next());
                }
                '\\' => {
                    listed.push_str(&self.source(&std::mem::take(&mut path), cwd, object));
                    listed.push(letter);
                }
                letter if letter.is_whitespace() => {
                    let ended = path.ends_with(':');
                    listed.push_str(&self.source(&std::mem::take(&mut path), cwd, object));
                    listed.push(letter);
                    object &= !ended;
                }
                letter => path.push(letter),
            }
        }
        listed.push_str(&self.source(&path, cwd, object));
        listed
    }

    /// One path of such a list, its marks kept.
    fn source(&self, path: &str, cwd: &Path, object: bool) -> String {
        if object || path.is_empty() || path.ends_with(':') {
            return path.to_owned();
        }
        let mut below = path;
        let mut from = cwd;
        while let Some(rest) = below.strip_prefix("../") {
            (below, from) = (rest, from.parent().unwrap_or(from));
        }
        let whole = from.join(below.strip_prefix("./").unwrap_or(below));
        let link = self.dir.join(LINK);
        if let Ok(file) = whole.strip_prefix(&link) {
            return format!("{}/{}", marked(&self.checkout), file.display());
        }
        let moved = Path::new(path).is_relative() && cwd != self.dir.join("build");
        match moved {
            true => whole.display().to_string(),
            false => path.to_owned(),
        }
    }
}

/// `path` with the signs marked that end or change a name in such a list.
fn marked(path: &str) -> String {
    path.replace('$', "$$")
        .replace(' ', "\\ ")
        .replace('#', "\\#")
}

#[cfg(test)]
mod tests;
