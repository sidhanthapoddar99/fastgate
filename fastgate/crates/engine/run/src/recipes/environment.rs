//! The variables that a block's commands get.

use super::Blocks;
use fastgate_workspace::config::Filled;
use std::collections::{BTreeMap, BTreeSet};

impl Blocks<'_> {
    /// The shell's variables that reach a block and count for it: those that the project keeps, and
    /// those that say where a language's own tools are.
    pub(super) fn kept(&self) -> BTreeMap<String, Option<String>> {
        let own = self.config.pass_env.iter().cloned();
        let tools = self.languages.inherited_env().map(str::to_owned);
        let names: BTreeSet<String> = own.chain(tools).collect();
        let value = |name: String| (name.clone(), std::env::var(name).ok());
        names.into_iter().map(value).collect()
    }

    pub(super) fn environment(&self, filled: &Filled) -> BTreeMap<String, String> {
        if self.config.strict_env
            && let Ok(env) = crate::session::environment::strict(
                self.config,
                self.languages,
                self.root,
                &filled.env,
                filled.env.clone(),
            )
        {
            return env;
        }
        let mut env = crate::resource_command::environment();
        let locale = std::env::vars_os().filter_map(|(name, value)| {
            let name = name.into_string().ok()?;
            let is_locale = name.starts_with("LC_");
            is_locale.then_some((name, value.into_string().ok()?))
        });
        env.extend(locale);
        let kept = self.kept().into_iter();
        env.extend(kept.filter_map(|(name, value)| Some((name, value?))));
        env.extend(filled.env.clone());
        env
    }
}
