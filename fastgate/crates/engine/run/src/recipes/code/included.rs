//! The files that Rust code takes in as it is compiled, such as the text of `include_str!`. They can
//! lie outside its package, and Cargo names none of them before it has built the code.

use super::super::Blocks;
use super::super::evidence::Stamps;
use super::Code;
use fastgate_base::path::lexical;
use fastgate_cache::input::InputKind;
use fastgate_reuse::rust::docs::{self, Base, Macro};
use fastgate_workspace::config::{Block, CodeLanguage};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The files that each source takes in, for those that take one, and whether each is code itself.
pub(in crate::recipes) type Included = BTreeMap<PathBuf, BTreeMap<PathBuf, bool>>;

impl Blocks<'_> {
    /// Counts each file that the code of a Rust block takes in, to any depth. The answer of `prior`
    /// stands for each source that has not changed.
    pub(in crate::recipes) fn include(
        &self,
        block: &Block,
        (code, prior): (&mut Code, Option<&Code>),
        stamps: &mut Stamps<'_>,
    ) -> Result<(), String> {
        if block.language != Some(CodeLanguage::Rust) {
            return Ok(());
        }
        let makes = self.makes(block);
        let own = |path: &PathBuf| {
            let name = path.strip_prefix(self.root).ok().and_then(Path::to_str);
            name.is_some_and(&makes)
        };
        let sources = code.files.iter();
        let sources = sources.filter(|path| path.extension().is_some_and(|ending| ending == "rs"));
        let mut next: Vec<PathBuf> = sources.cloned().collect();
        let mut seen: BTreeSet<PathBuf> = next.iter().cloned().collect();
        let mut included = Included::new();
        while let Some(source) = next.pop() {
            let known = prior.filter(|_| stamps.unmoved(&source));
            let mut found = match known {
                Some(code) => code.included.get(&source).cloned().unwrap_or_default(),
                None => of(&source)?,
            };
            found.retain(|path, _| !own(path));
            for (path, code) in &found {
                stamps.take(path.clone(), InputKind::Content)?;
                if *code && seen.insert(path.clone()) {
                    next.push(path.clone());
                }
            }
            if !found.is_empty() {
                included.insert(source, found);
            }
        }
        code.included = included;
        Ok(())
    }
}

/// The files that the source at `path` names in a file macro or places as a module. One that is not
/// there is behind a condition that does not hold here, or its build fails.
fn of(path: &Path) -> Result<BTreeMap<PathBuf, bool>, String> {
    let told = |why| format!("`{}` could not be read: {why}", path.display());
    let bytes = std::fs::read(path).map_err(told)?;
    let text = String::from_utf8_lossy(&bytes);
    let Some(named) = docs::mentions(&text).then(|| docs::named(&text)).flatten() else {
        return Ok(BTreeMap::new());
    };
    let folder = path.parent().unwrap_or(path);
    let package = || {
        let mut above = folder.ancestors();
        above.find(|folder| folder.join("Cargo.toml").is_file())
    };
    let files = named.files.into_iter().filter_map(|(by, base, file)| {
        let from = match base {
            Base::Source => folder,
            Base::Package => package()?,
        };
        Some((from.join(file), by == Macro::Code))
    });
    let modules = named.modules.into_iter();
    let modules = modules.map(|file| (folder.join(file), true));
    let all = files.chain(modules);
    let all = all.map(|(path, code)| (lexical(&path), code));
    Ok(all
        .filter(|(path, _)| path.is_file() && !fastgate_base::forbidden(path))
        .collect())
}
