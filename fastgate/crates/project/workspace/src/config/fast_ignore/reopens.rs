//! Which `!` lines keep a path that Git ignores. Git shows every edit to a tracked file, so a line
//! that keeps only tracked files gives a pass nothing Git cannot see. A line that keeps an ignored
//! file does, and a target that may read that file must be looked up on every change set.
use super::*;

/// One `!` line that keeps a path Git ignores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reopens<'a> {
    /// The rule file, relative to the project root.
    pub file: &'a str,
    /// Its line, from 1.
    pub line: u32,
    /// The line as written.
    pub text: &'a str,
    /// The folder, or the path, below which every path the line can keep lies: its literal part.
    /// It is the rule file's own folder when the line starts with a wildcard or has no `/`.
    pub base: &'a Path,
}

impl FastIgnore {
    /// The `!` lines that keep one of `ignored`: Git's listing of the paths it ignores, relative
    /// to the project root and spelled with a trailing `/` for a folder it lists whole, as
    /// `git ls-files --others --ignored --directory` gives them, with `/` for the root.
    pub fn reopens<'a>(&'a self, ignored: &[String]) -> Vec<Reopens<'a>> {
        if !self.has_exceptions() {
            return Vec::new();
        }
        let kept: Vec<(&Path, bool)> = ignored
            .iter()
            .filter_map(|entry| {
                let folder = entry.ends_with('/');
                let local = Path::new(entry.trim_matches('/'));
                let path = self.prefix.join(local);
                let kept = local.as_os_str().is_empty()
                    || self.keeps(&path, folder)
                    || folder && self.may_keep_below(&path);
                kept.then_some((local, folder))
            })
            .collect();
        if kept.is_empty() {
            return Vec::new();
        }
        let rules = self.rules.exceptions.iter();
        let found = rules.filter(|rule| rule.keeps_any(&kept));
        let found = found.map(|rule| Reopens {
            file: &rule.file,
            line: rule.line,
            text: &rule.text,
            base: &rule.fixed,
        });
        found.collect()
    }
}

impl Exception {
    /// Whether this line keeps one of `kept`, the paths the rules keep, or may keep a path below
    /// one that Git lists as a folder whole, naming nothing inside.
    fn keeps_any(&self, kept: &[(&Path, bool)]) -> bool {
        let fixed = &self.fixed;
        // Windows folds case, so a literal base may name a path in other letters.
        let near =
            |path: &Path| cfg!(windows) || path.starts_with(fixed) || fixed.starts_with(path);
        let base = Path::new(&self.file).parent().unwrap_or(Path::new(""));
        let line = std::cell::OnceCell::new();
        kept.iter().any(|&(path, folder)| {
            let own = path.strip_prefix(base).unwrap_or(Path::new(""));
            if folder || own.as_os_str().is_empty() {
                return near(path);
            }
            // The rules compiled this line already, so it compiles here too; if not, count it.
            let line = line.get_or_init(|| self.matcher());
            line.as_ref().is_none_or(|line| {
                near(path) && line.matched_path_or_any_parents(own, false).is_whitelist()
            })
        })
    }

    /// This line alone, as the rules compiled it.
    fn matcher(&self) -> Option<Gitignore> {
        let line = super::git_line(&self.text)?;
        let mut builder = GitignoreBuilder::new("");
        builder.case_insensitive(cfg!(windows)).ok()?;
        builder.add_line(None, &line).ok()?;
        builder.build().ok()
    }
}
