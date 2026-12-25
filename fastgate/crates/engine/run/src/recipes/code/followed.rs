//! The scripts that a block's commands start, with everything that they import.

use super::Code;
use crate::recipes::Blocks;
use crate::recipes::moment::Names;
use fastgate_base::fs::regular;
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use fastgate_workspace::imports::{Sources, js, python};
use fastgate_workspace::select::chosen::Chosen;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The most bytes that one look for imports reads.
const MOST: usize = 64 << 20;

/// The bytes of the files that one look for imports gets to, each read once.
struct Reads<'a> {
    root: &'a Path,
    /// How many bytes it still takes.
    left: Cell<usize>,
    known: RefCell<BTreeMap<String, Option<Vec<u8>>>>,
}

impl<'a> Reads<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            left: Cell::new(MOST),
            known: RefCell::default(),
        }
    }

    /// `None` for a link, for a file that is not text, and past the most bytes. Then whoever imports
    /// the file counts as unknown.
    fn get(&self, path: &str) -> Option<Vec<u8>> {
        let mut known = self.known.borrow_mut();
        let read = known.entry(path.to_owned()).or_insert_with(|| {
            let most = self.left.get().min(4 << 20);
            let bytes = regular::read(&self.root.join(path), most).ok()??;
            self.left.set(self.left.get() - bytes.len());
            Some(bytes)
        });
        read.clone()
    }
}

impl Blocks<'_> {
    /// The scripts of the block's language, what they import, and what names the released packages
    /// for them. Where the imports can't be followed, all code of the language counts, but for a
    /// block whose `reads` name such code.
    pub(super) fn followed(
        &self,
        language: CodeLanguage,
        (block, filled): (&Block, &Filled),
        names: &Names,
    ) -> Result<Code, String> {
        let is_python = language == CodeLanguage::Python;
        let reads = if is_python { python::reads } else { js::reads };
        let mut scripts = self.scripts(block, filled);
        if is_python {
            scripts.extend(self.modules(block, filled));
        }
        scripts.retain(|path| reads(path));
        let mut found = match self.imported(is_python, &scripts, names) {
            Some(found) => found,
            None if names_code(block, reads, names) => scripts,
            None => {
                let all = names.all.iter().filter(|path| reads(path));
                all.cloned().collect()
            }
        };
        let settings: &[&str] = if is_python {
            &python::PACKAGES
        } else {
            &js::PACKAGES
        };
        let known: BTreeSet<&str> = names.all.iter().map(String::as_str).collect();
        let above = found.iter().flat_map(|path| above(path, settings));
        let above: Vec<String> = above.filter(|path| known.contains(path.as_str())).collect();
        found.extend(above);
        let makes = self.makes(block);
        found.retain(|path| !makes(path));
        let mut code = Code::default();
        let place = (self.root, names);
        found.iter().for_each(|name| code.take(place, name));
        code.from.clone_from(&code.files);
        // Imports name no data. Without `reads`, all that is not this language's code may be some.
        if !block.has_reads {
            let data = names.all.iter().filter(|path| !reads(path));
            for name in data.filter(|path| !makes(path)) {
                code.take(place, name);
            }
        }
        Ok(code)
    }

    /// `scripts` with everything that they import, or `None` when the code does not say it.
    fn imported(
        &self,
        is_python: bool,
        scripts: &BTreeSet<String>,
        names: &Names,
    ) -> Option<BTreeSet<String>> {
        if scripts.is_empty() {
            return None;
        }
        let read = Reads::new(self.root);
        let content = |path: &str| read.get(path);
        let sources = Sources {
            files: names.all.iter().map(|path| (path.clone(), None)).collect(),
            read: Some(&content),
            tests: scripts.clone(),
            ..Sources::default()
        };
        let reach = match is_python {
            true => python::scan(&sources),
            false => js::scan(&sources, false),
        };
        let mut found = scripts.clone();
        for script in scripts {
            if reach.wide(script).is_some() {
                return None;
            }
            found.extend(reach.files(script).map(str::to_owned));
            found.extend(reach.built(script).iter().cloned());
        }
        let computes = |path: &String| {
            let bytes = read.get(path);
            bytes.is_some_and(|bytes| python::computes(&String::from_utf8_lossy(&bytes)))
        };
        (!is_python || !found.iter().any(computes)).then_some(found)
    }

    /// The files behind each `python -m <module>` of the commands.
    fn modules(&self, block: &Block, filled: &Filled) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        for words in &filled.run {
            let mut after = words.iter().skip_while(|word| *word != "-m").skip(1);
            let Some(module) = after.next() else {
                continue;
            };
            let place = module.replace('.', "/");
            let files = [format!("{place}.py"), format!("{place}/__main__.py")];
            found.extend(files.iter().filter_map(|file| self.named(block, file)));
        }
        found
    }
}

/// Whether the file can be one that the block's language finds. It says so without a look at any
/// file, so that an edit elsewhere needs none.
pub(in crate::recipes) fn may_be_code(block: &Block, path: &str) -> bool {
    let (reads, settings): (fn(&str) -> bool, &[&str]) = match block.language {
        None => return false,
        Some(CodeLanguage::Rust | CodeLanguage::Go) => return !block.packages.is_empty(),
        Some(CodeLanguage::Python) => (python::reads, &python::PACKAGES),
        Some(_) => (js::reads, &js::PACKAGES),
    };
    let name = path.rsplit('/').next().unwrap_or(path);
    !block.has_reads || reads(path) || settings.contains(&name)
}

/// Whether the block's `reads` name some of its language's code.
fn names_code(block: &Block, reads: fn(&str) -> bool, names: &Names) -> bool {
    let said = Chosen::new(&block.reads, "reads", &mut Vec::new());
    let mut code = names.all.iter().filter(|path| reads(path));
    said.is_some_and(|said| code.any(|path| said.holds(path)))
}

/// Each of `settings` in the folder of `path` and in every one above it.
fn above<'s>(path: &str, settings: &'s [&str]) -> impl Iterator<Item = String> + use<'s> {
    let folders: Vec<_> = Path::new(path)
        .ancestors()
        .skip(1)
        .map(Path::to_owned)
        .collect();
    folders.into_iter().flat_map(move |folder| {
        let file = move |name: &&str| folder.join(name).to_string_lossy().into_owned();
        settings.iter().map(file)
    })
}
