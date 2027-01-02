//! From the files in `recipes/` to the blocks of the model.

use crate::config::de::Sourced;
use crate::config::form::keys::recipe::{Block, Recipe};
use crate::config::form::keys::words::{Env, Text, Texts};
use crate::config::keys::recipe::BlockDef;
use crate::config::keys::words::expand;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;

/// Every recipe of the project, by the name of its file.
pub type Files = BTreeMap<String, Sourced<Recipe>>;

/// Every block by its full name: `engine.wasm`, or `types` for a recipe without `blocks`.
pub fn blocks(files: &Files, faults: &mut Vec<Diagnostic>) -> BTreeMap<String, Sourced<BlockDef>> {
    let mut blocks = BTreeMap::new();
    for (name, file) in files {
        misplaced(file, faults);
        let others: Texts = file
            .value
            .recipes
            .iter()
            .flat_map(|at| named(files, at))
            .collect();
        for (own, block) in file.value.parts() {
            let at = own.and_then(|own| file.value.blocks.as_ref()?.get(own));
            let (source, key) = at.map_or((&file.source, &file.key), |at| (&at.source, &at.key));
            let mut after = others.clone();
            after.extend(
                block
                    .depends_on
                    .iter()
                    .map(|at| beside(files, name, at, faults)),
            );
            let def = Sourced {
                value: def(block, after, faults),
                source: source.clone(),
                key: key.clone(),
            };
            blocks.insert(full(name, own), def);
        }
    }
    blocks
}

/// The full names behind one entry of `recipes:`: a whole recipe stands for each of its blocks. A
/// name that no recipe has stays, and the check of the blocks tells it.
pub fn named(files: &Files, at: &Text) -> Texts {
    let one = |value: String| Sourced {
        value,
        source: at.source.clone(),
        key: at.key.clone(),
    };
    let Some(file) = files.get(&at.value) else {
        return vec![at.clone()];
    };
    let parts = file.value.parts();
    parts
        .iter()
        .map(|(own, _)| one(full(&at.value, *own)))
        .collect()
}

/// The variables that a check gets of the blocks `named` in its `recipes`, written as if they stood
/// in its own `env`: the values of `args` are in place, and `{project}` is still the word. The
/// check's own `env` wins over them.
pub fn exported(
    blocks: &BTreeMap<String, Sourced<BlockDef>>,
    named: &Texts,
    faults: &mut Vec<Diagnostic>,
) -> Env {
    let mut found = Env::new();
    for block in named.iter().filter_map(|name| blocks.get(&name.value)) {
        for name in &block.value.export {
            let text = match value_of(&block.value, &name.value) {
                Ok(text) => text,
                Err(why) => {
                    faults.push(name.diagnostic(&codes::config::BAD_VALUE, why));
                    continue;
                }
            };
            let other = found.get(&name.value).filter(|other| other.value != text);
            if let Some(other) = other {
                let why = format!(
                    "one check gets `{}` from two recipes with two values: `{}` and `{text}`",
                    name.value, other.value
                );
                faults.push(name.diagnostic(&codes::config::BAD_VALUE, why));
                continue;
            }
            let value = Sourced {
                value: text,
                ..name.clone()
            };
            found.insert(name.value.clone(), value);
        }
    }
    found
}

/// The variable `name` of a block, as a check can write it.
fn value_of(block: &BlockDef, name: &str) -> Result<String, String> {
    if block.request.contains_key(name) {
        return Err(format!(
            "`{name}` is a value of `request`, and the block has ended before a check starts"
        ));
    }
    let known = |word: &str| match (word, block.args.get(word)) {
        (_, Some(value)) => written(&value.value, |word| Err(unknown(word))),
        _ => Err(unknown(word)),
    };
    match block.env.get(name) {
        Some(value) => written(&value.value, known),
        None => Err(format!("`{name}` is not in `env` of the recipe")),
    }
}

/// `text` with its names in place, ready to be read once more: braces stay doubled, and
/// `{project}` waits for the checkout.
fn written(text: &str, value: impl Fn(&str) -> Result<String, String>) -> Result<String, String> {
    let mut parts = Vec::new();
    // Each value moves aside, so that only the braces of the text itself are doubled again.
    let text = expand(text, |name| {
        parts.push(match name {
            "project" => "{project}".to_owned(),
            _ => value(name)?,
        });
        Ok("\0".into())
    })?;
    let text = text.replace('{', "{{").replace('}', "}}");
    let mut parts = parts.into_iter();
    let mut made = String::new();
    for (at, plain) in text.split('\0').enumerate() {
        made.extend((at > 0).then(|| parts.next()).flatten());
        made.push_str(plain);
    }
    Ok(made)
}

fn unknown(name: &str) -> String {
    format!("`{{{name}}}` has no value in `args`")
}

fn full(recipe: &str, block: Option<&str>) -> String {
    block.map_or_else(|| recipe.to_owned(), |block| format!("{recipe}.{block}"))
}

/// An entry of `depends-on`, which names a block of the same file.
fn beside(files: &Files, recipe: &str, at: &Text, faults: &mut Vec<Diagnostic>) -> Text {
    let own = files[recipe].value.blocks.as_ref();
    let other = at.value.split('.').next().unwrap_or_default();
    if own.is_none_or(|own| !own.contains_key(&at.value)) && files.contains_key(other) {
        faults.push(at.diagnostic(
            &codes::config::BAD_VALUE,
            format!(
                "`depends-on` names blocks of the same file; name `{}` in `recipes:` at the top",
                at.value
            ),
        ));
    }
    Sourced {
        value: full(recipe, Some(&at.value)),
        source: at.source.clone(),
        key: at.key.clone(),
    }
}

fn misplaced(file: &Sourced<Recipe>, faults: &mut Vec<Diagnostic>) {
    for option in file.value.misplaced() {
        faults.push(file.child_diagnostic(
            option,
            &codes::config::BAD_VALUE,
            format!("write `{option}` in a block, or leave out `blocks`"),
        ));
    }
    if file.value.blocks.as_ref().is_some_and(BTreeMap::is_empty) {
        let why = "`blocks` has no block";
        faults.push(file.child_diagnostic("blocks", &codes::config::BAD_VALUE, why));
    }
}

fn def(block: Block, depends_on: Texts, faults: &mut Vec<Diagnostic>) -> BlockDef {
    let mut run = Vec::new();
    for launch in block.run.iter().flat_map(Sourced::launches) {
        if launch.background {
            faults.push(launch.words.diagnostic(
                &codes::config::BAD_VALUE,
                "a program that stays on is a service; a recipe makes its files and ends",
            ));
        }
        run.push(launch.words);
    }
    BlockDef {
        description: block.description.map(|text| text.value),
        run,
        root: block.root,
        reads: block.reads,
        writes: block.writes,
        ram_folder: block.ram_folder.map(|folder| folder.variable),
        packages: block.packages,
        language: block.language,
        platform: block.platform,
        depends_on,
        args: block.args,
        env: block.env,
        export: block.export,
        limit: block.limit,
        request: block.request,
        cleanup: block.cleanup.iter().flat_map(Sourced::lines).collect(),
        reuse: block.reuse,
        wrap: None,
    }
}

#[cfg(test)]
mod tests;
