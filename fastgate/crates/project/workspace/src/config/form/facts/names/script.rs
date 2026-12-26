//! The names in the settings of Vitest and Jest. Both leave out by themselves what is no test for
//! them, so a glob may take more than theirs does.

use super::literal::{Found, find, roots};
use super::{Facts, Said, Unread, ending};
use crate::config::keys::target::Runner;
use crate::init::tree::{folder, join, resolve, within};
use globset::GlobMatcher;

impl Facts<'_> {
    pub(super) fn vitest_names(&self, at: &str) -> Option<Said> {
        // Only the list right in `test` is about tests. Others are for coverage or for types.
        let own = |found: &Found| found.inside == "test";
        self.script_names(at, &["vite.", "vitest."], &["include"], &own)
    }

    pub(super) fn jest_names(&self, at: &str) -> Option<Said> {
        let heads = ["jest.", "package.json"];
        self.script_names(at, &heads, &["testMatch", "testRegex"], &|_| true)
    }

    /// For Jest's regular expressions, only Jest can choose the files. An empty list
    /// leaves it the entire project when the settings do not prove every folder.
    pub(crate) fn jest_roots(&self, at: &str) -> Option<Vec<String>> {
        let names = self.names(Runner::Jest, at);
        let unread = names.unread.as_ref().filter(|u| u.key == "testRegex")?;
        let text = self.text(&unread.file)?;
        let roots = (folder(&unread.file) == at)
            .then(|| literal_roots(at, &text))
            .flatten();
        Some(roots.unwrap_or_default())
    }

    fn script_names(
        &self,
        at: &str,
        heads: &[&str],
        keys: &[&'static str],
        counts: &dyn Fn(&Found) -> bool,
    ) -> Option<Said> {
        let mut said = Said {
            usual: true,
            ..Said::default()
        };
        for name in self.settings(at, heads) {
            let file = join(at, &name);
            let Some(text) = self.text(&file) else {
                continue;
            };
            for &key in keys.iter().filter(|key| text.contains(**key)) {
                for found in find(&text, key).iter().filter(|found| counts(found)) {
                    // Only a glob can be compared here, and `testRegex` holds none.
                    let globs = found.words.as_ref().filter(|_| key != "testRegex");
                    match globs.and_then(|globs| matchers(globs)) {
                        Some(globs) => said.own.extend(globs),
                        None => {
                            said.unread = Some(Unread {
                                file: file.clone(),
                                key,
                                plain: keys[0],
                            });
                        }
                    }
                }
            }
        }
        (!said.own.is_empty() || said.unread.is_some()).then_some(said)
    }

    /// The settings files of a tool in this folder, also those that only a flag or a script names.
    fn settings(&self, at: &str, heads: &[&str]) -> Vec<String> {
        let listing = self.listing(at);
        let is_one = |name: &&String| {
            let mut heads = heads.iter();
            heads.any(|head| name.starts_with(head))
                && (*name == "package.json"
                    || name.contains("config")
                    || name.contains("workspace"))
        };
        listing.files.iter().filter(is_one).cloned().collect()
    }
}

/// Take the list as a whole. A partial list would silently narrow the suite.
fn literal_roots(at: &str, text: &str) -> Option<Vec<String>> {
    let folder = |word: &String| {
        let path = word.strip_prefix("<rootDir>/").unwrap_or(word);
        let path = resolve(at, path)?;
        let plain = |c: char| c.is_alphanumeric() || "/_-".contains(c);
        (within(&path, at) && path != at && path.chars().all(plain)).then_some(path)
    };
    roots(text)?.iter().map(folder).collect()
}

/// The globs that take files in, or `None` when one can't be read. A line that leaves files out
/// is the tool's matter.
fn matchers(globs: &[String]) -> Option<Vec<GlobMatcher>> {
    let takes = |glob: &&String| !glob.starts_with('!') || glob.starts_with("!(");
    globs.iter().filter(takes).map(|glob| wider(glob)).collect()
}

/// The glob for a path from the main folder, whatever folder the tool compares it from.
fn wider(glob: &str) -> Option<GlobMatcher> {
    let mut rest = glob.trim_start_matches("<rootDir>").trim_start_matches('/');
    while let Some(inner) = rest.strip_prefix("./").or_else(|| rest.strip_prefix("../")) {
        rest = inner;
    }
    ending(&braces(rest), false)
}

/// The groups `?(a|b)` and `@(a|b)` as braces. Any other of these may stand for every name.
fn braces(glob: &str) -> String {
    let mut made = String::new();
    let mut open = Vec::new();
    let mut chars = glob.chars().peekable();
    while let Some(one) = chars.next() {
        let group = "?@+*!".contains(one) && chars.peek() == Some(&'(');
        match one {
            '?' | '@' if group => {
                chars.next();
                made.push_str(if one == '?' { "{," } else { "{" });
                open.push('}');
            }
            _ if group => {
                skip(&mut chars);
                made.push('*');
            }
            '|' if !open.is_empty() => made.push(','),
            ')' if !open.is_empty() => made.extend(open.pop()),
            _ => made.push(one),
        }
    }
    made
}

/// Goes past a group in round brackets.
fn skip(chars: &mut impl Iterator<Item = char>) {
    let mut depth = 0_usize;
    for one in chars {
        match one {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return;
        }
    }
}
