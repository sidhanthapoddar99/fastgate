//! Which files of the checkout select a target because a recipe reads them.

use super::{Block, Recipes};
use crate::config::keys::recipe::Language;
use crate::config::load::path::is_glob;
use crate::select::Pattern;
use crate::select::chosen::taken;

/// Everything that a change of selects the targets behind these blocks: what they read, the
/// scripts that their commands name, and the code of their language. The last is wider than what a
/// block uses, because only the language's own tool knows that. The pass then answers exactly.
pub(in crate::config::build) fn made_from(recipes: &Recipes, target: &str) -> Vec<Pattern> {
    let blocks = recipes.needed([target]);
    let blocks = blocks.into_iter().map(|name| &recipes.blocks[name]);
    blocks.flat_map(of).collect()
}

fn of(block: &Block) -> Vec<Pattern> {
    let pattern = |glob: String| Pattern {
        glob,
        source: block.source.clone(),
    };
    let scripts = named(block).map(pattern);
    let code = code(block).iter().map(|glob| pattern((*glob).to_owned()));
    // A file that a block leaves out may still select its targets. The pass answers exactly.
    taken(&block.reads)
        .cloned()
        .chain(scripts)
        .chain(code)
        .collect()
}

/// The words of the commands that can be the path of a file, from the project's main folder.
fn named(block: &Block) -> impl Iterator<Item = String> {
    let words = block.run.iter().chain(&block.cleanup).flatten();
    let path = |word: &String| {
        let plain =
            !word.starts_with('-') && !word.contains(['{', '$', ' ', '=']) && !is_glob(word);
        let below = format!("{}/{word}", block.root);
        (plain && word.contains(['.', '/']) && !word.starts_with('/'))
            .then(|| super::plain(below.trim_start_matches('/')).ok())
            .flatten()
            .filter(|path| !path.is_empty())
    };
    words.filter_map(path)
}

fn code(block: &Block) -> &'static [&'static str] {
    match block.language {
        // A package may hold any file, and only the tool knows the packages' folders.
        Some(Language::Rust | Language::Go) if !block.packages.is_empty() => &["**"],
        // Any file may be the data of a script whose block names none.
        Some(_) if block.packages.is_empty() && block.reads.is_empty() => &["**"],
        Some(Language::Python) => &["**/*.py", "**/*.pyi"],
        Some(Language::TypeScript | Language::JavaScript) => &[
            "**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs,json}",
            "**/bun.lock",
            "**/pnpm-lock.yaml",
            "**/yarn.lock",
        ],
        _ => &[],
    }
}
