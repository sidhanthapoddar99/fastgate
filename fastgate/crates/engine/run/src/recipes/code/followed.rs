//! The scripts that a block's commands start, with everything that they import.

use super::{Code, Names};
use crate::recipes::Blocks;
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use fastgate_workspace::imports::{Sources, js, python};
use fastgate_workspace::select::chosen::Chosen;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The most bytes that one look for imports reads.
const MOST: usize = 64 << 20;

/// The files that say which released packages a script gets, by their names.
const PYTHON: [&str; 6] = [
    "pyproject.toml",
    "uv.lock",
    "poetry.lock",
    "requirements.txt",
    "setup.cfg",
    ".python-version",
];
const WEB: [&str; 8] = [
    "package.json",
    "bun.lock",
    "bun.lockb",
    "pnpm-lock.yaml",
    "package-lock.json",
    "yarn.lock",
    "tsconfig.json",
    "bunfig.toml",
];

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
        let mut found = match self.imported(is_python, &scripts, names)? {
            Some(found) => found,
            None if names_code(block, reads, names) => scripts,
            None => {
                let all = names.all.iter().filter(|path| reads(path));
                all.cloned().collect()
            }
        };
        let settings: &[&str] = if is_python { &PYTHON } else { &WEB };
        let known: BTreeSet<&str> = names.all.iter().map(String::as_str).collect();
        let above = found.iter().flat_map(|path| above(path, settings));
        let above: Vec<String> = above.filter(|path| known.contains(path.as_str())).collect();
        found.extend(above);
        let makes = self.makes(block);
        found.retain(|path| !makes(path));
        let mut code = Code::default();
        found.iter().for_each(|name| code.take(self.root, name));
        code.from.clone_from(&code.files);
        // Imports name no data. Without `reads`, all that is not this language's code may be some.
        if !block.has_reads {
            let data = names.all.iter().filter(|path| !reads(path));
            for name in data.filter(|path| !makes(path)) {
                code.take(self.root, name);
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
    ) -> Result<Option<BTreeSet<String>>, String> {
        let reads = if is_python { python::reads } else { js::reads };
        if scripts.is_empty() {
            return Ok(None);
        }
        let Some(bytes) = self.contents(names, reads) else {
            return Ok(None);
        };
        let files = names.all.iter();
        let sources = Sources {
            files: files
                .map(|path| (path.clone(), bytes.get(path.as_str()).map(Vec::as_slice)))
                .collect(),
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
                return Ok(None);
            }
            found.extend(reach.files(script).map(str::to_owned));
            found.extend(reach.built(script).iter().cloned());
        }
        let computes = |path: &String| {
            let bytes = bytes.get(path.as_str());
            bytes.is_some_and(|bytes| python::computes(&String::from_utf8_lossy(bytes)))
        };
        Ok((!is_python || !found.iter().any(computes)).then_some(found))
    }

    /// The bytes of each file that the scan reads, or `None` when there are too many.
    fn contents<'n>(
        &self,
        names: &'n Names,
        reads: fn(&str) -> bool,
    ) -> Option<BTreeMap<&'n str, Vec<u8>>> {
        let mut left = MOST;
        let mut bytes = BTreeMap::new();
        for path in names.all.iter().filter(|path| reads(path)) {
            // A link or a file that is no text is left out, and then its readers count as unknown.
            let read = fastgate_base::fs::regular::read(&self.root.join(path), left.min(4 << 20));
            if let Ok(Some(content)) = read {
                left = left.checked_sub(content.len())?;
                bytes.insert(path.as_str(), content);
            }
        }
        Some(bytes)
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
        Some(CodeLanguage::Python) => (python::reads, &PYTHON),
        Some(_) => (js::reads, &WEB),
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
