//! `.fastgate/recipes/<name>.yaml`: how to make files that a check needs.

use super::words::{Args, Commands, Env, Language, Request, Run, Text, Texts};
use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;

/// A disposable working folder for one recipe block.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RamFolder {
    /// The name in this block's env that points to a private build directory inside the checkout.
    pub variable: Text,
}

/// `.fastgate/recipes/<name>.yaml`. With several blocks, the options at the top hold for each of
/// them. A recipe with one block leaves out `blocks` and writes the block's options at the top.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = ".fastgate/recipes/<name>.yaml"))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Recipe {
    /// What the recipe makes. Normal: none.
    pub description: Option<Text>,
    /// Other recipes that run first, whole or one block of them: `types`, `engine.data`. Normal:
    /// none.
    #[serde(default)]
    pub recipes: Texts,
    /// The parts of the recipe, each kept on its own. They run side by side, unless one depends on
    /// another. A block is called `<file>.<block>`.
    pub blocks: Option<BTreeMap<String, Sourced<Block>>>,

    /// The language of the code that it builds or runs, so fastgate finds that code itself.
    /// Normal: none.
    pub language: Option<Sourced<Language>>,
    /// The system that it builds for, such as `wasm32-unknown-unknown`. Normal: this computer.
    pub platform: Option<Text>,
    /// Values for `{name}` in the commands. Normal: none.
    #[serde(default)]
    pub args: Args,
    /// Variables of the commands. Normal: none.
    #[serde(default)]
    pub env: Env,
    /// Names of `env` that each check gets which names this recipe in its `recipes`. The check's own
    /// `env` wins. Only without `blocks`. Normal: none.
    #[serde(default)]
    pub export: Texts,
    /// How long one block may take. Normal: `60m`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// The folder where the commands start. Normal: the project's main folder.
    pub root: Option<Text>,

    /// The commands, in order. Only without `blocks`.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub run: Option<Sourced<Run>>,
    /// Files that the commands open. Only without `blocks`. Normal: none.
    pub reads: Option<Texts>,
    /// Files that the commands make. Only without `blocks`. Normal: none.
    #[serde(default)]
    pub writes: Texts,
    /// Allow the RAM cache to supply a disposable folder for this step. Only on a single block.
    /// Keep files for other checks outside this directory. Normal: none.
    pub ram_folder: Option<RamFolder>,
    /// Packages whose files count, for Rust and Go. Only without `blocks`. Normal: none.
    #[serde(default)]
    pub packages: Texts,
    /// A free port, name or folder, by the variable that gets it. Only without `blocks`. Normal:
    /// none.
    #[serde(default)]
    pub request: Request,
    /// Commands at the end, also when one of `run` fails. Only without `blocks`. Normal: none.
    pub cleanup: Option<Sourced<Commands>>,
    /// `false`: runs every time. Only without `blocks`. Normal: `true`.
    pub reuse: Option<Sourced<bool>>,
}

/// One block of a recipe. It runs again when something that it reads changed, or when something
/// that it writes is missing.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Block {
    /// What the block makes. Normal: none.
    pub description: Option<Text>,
    /// The commands, in order. When one fails, the block fails and the later ones do not run.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub run: Option<Sourced<Run>>,
    /// Files that the commands open, from the project's main folder. A script that a command names
    /// counts by itself. Without `reads`, `packages` and a language the block runs every time.
    /// Normal: none.
    pub reads: Option<Texts>,
    /// Files that the commands make, from the project's main folder. Without it the block runs every
    /// time. Normal: none.
    #[serde(default)]
    pub writes: Texts,
    /// Allow the RAM cache to supply a disposable folder for this step. Only on a single block.
    /// Keep files for other checks outside this directory. Normal: none.
    pub ram_folder: Option<RamFolder>,
    /// Packages whose files count, with everything that they use, for Rust and Go. Normal: none.
    #[serde(default)]
    pub packages: Texts,
    /// Blocks of this file that run first. This block may read what they wrote. Normal: none.
    #[serde(default)]
    pub depends_on: Texts,
    /// The language of the code that it builds or runs. Normal: the recipe's.
    pub language: Option<Sourced<Language>>,
    /// The system that it builds for. Normal: the recipe's.
    pub platform: Option<Text>,
    /// Values for `{name}` in the commands. They win over the recipe's, name by name. Normal: none.
    #[serde(default)]
    pub args: Args,
    /// Variables of the commands. They win over the recipe's, name by name. Normal: none.
    #[serde(default)]
    pub env: Env,
    /// Names of its `env` that each check gets which names this block in its `recipes`. The check's
    /// own `env` wins. Normal: none.
    #[serde(default)]
    pub export: Texts,
    /// How long the block may take. Normal: the recipe's.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// The folder where the commands start. Normal: the recipe's.
    pub root: Option<Text>,
    /// What must be different in each run, by the variable that gets it: `port`, `name` or
    /// `folder`. It lives as long as the block runs. Normal: none.
    #[serde(default)]
    pub request: Request,
    /// Commands at the end of the block, also when one of `run` fails. They must do no harm when
    /// they run twice. Normal: none.
    pub cleanup: Option<Sourced<Commands>>,
    /// `false`: the block runs every time. Normal: `true`.
    pub reuse: Option<Sourced<bool>>,
}

impl Recipe {
    /// Every block with the recipe's options under its own, by the block's name. A recipe without
    /// `blocks` has one, and its name is `None`: it is called as the file.
    pub fn parts(&self) -> Vec<(Option<&str>, Block)> {
        let Some(blocks) = &self.blocks else {
            return vec![(None, self.only())];
        };
        blocks
            .iter()
            .map(|(name, block)| (Some(name.as_str()), self.under(&block.value)))
            .collect()
    }

    /// The one block of a recipe without `blocks`.
    fn only(&self) -> Block {
        Block {
            description: self.description.clone(),
            run: self.run.clone(),
            reads: self.reads.clone(),
            writes: self.writes.clone(),
            ram_folder: self.ram_folder.clone(),
            packages: self.packages.clone(),
            depends_on: Vec::new(),
            language: self.language.clone(),
            platform: self.platform.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            export: self.export.clone(),
            limit: self.limit.clone(),
            root: self.root.clone(),
            request: self.request.clone(),
            cleanup: self.cleanup.clone(),
            reuse: self.reuse.clone(),
        }
    }

    fn under(&self, block: &Block) -> Block {
        let mut block = block.clone();
        block.language = block.language.or_else(|| self.language.clone());
        block.platform = block.platform.or_else(|| self.platform.clone());
        block.limit = block.limit.or_else(|| self.limit.clone());
        block.root = block.root.or_else(|| self.root.clone());
        super::words::below(&mut block.args, &self.args);
        super::words::below(&mut block.env, &self.env);
        block
    }

    /// The options that only a recipe without `blocks` takes, and that stand at the top although
    /// there are blocks, by name.
    pub fn misplaced(&self) -> Vec<&'static str> {
        if self.blocks.is_none() {
            return Vec::new();
        }
        [
            ("run", self.run.is_some()),
            ("reads", self.reads.is_some()),
            ("writes", !self.writes.is_empty()),
            ("ram-folder", self.ram_folder.is_some()),
            ("packages", !self.packages.is_empty()),
            ("export", !self.export.is_empty()),
            ("request", !self.request.is_empty()),
            ("cleanup", self.cleanup.is_some()),
            ("reuse", self.reuse.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, there)| there.then_some(name))
        .collect()
    }
}
