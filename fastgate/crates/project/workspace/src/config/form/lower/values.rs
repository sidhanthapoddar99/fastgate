//! `{name}` in the words of a check. A value of `args` is put in at load, so the check counts the
//! words that it really starts with.

use super::out::placed;
use crate::config::form::keys::words::{Args, Env, Text};
use crate::config::keys::words::expand;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;

/// The checkout's own path in a value of the model's `env`. The engine puts it in at the start, so
/// a pass counts for every worktree.
const CHECKOUT: &str = "{root}";
/// The name that stands for it in a config.
const PROJECT: &str = "project";

/// The names that one check gives a value.
pub(crate) struct Values<'a> {
    pub(crate) args: &'a Args,
    /// Names that fastgate itself puts in when the command starts, such as `file`.
    pub(crate) later: &'a [&'a str],
}

impl Values<'_> {
    /// One word of a command.
    pub(crate) fn word(&self, text: &str) -> Result<String, String> {
        expand(text, |name| match self.args.get(name) {
            Some(value) => Ok(value.value.clone()),
            None if self.later.contains(&name) => Ok(format!("{{{name}}}")),
            None if name == PROJECT => {
                Err("`{project}` works in `env` only; a command starts in the checkout".into())
            }
            None => Err(unknown(name)),
        })
    }

    /// Every word of a list, each fault at its own place.
    pub(crate) fn words(&self, words: &[Text], faults: &mut Vec<Diagnostic>) -> Vec<Text> {
        let words = words.iter().filter_map(|at| {
            self.word(&at.value)
                .map(|value| placed(at, value))
                .map_err(|why| faults.push(at.diagnostic(&codes::config::BAD_VALUE, why)))
                .ok()
        });
        words.collect()
    }

    /// Variables, where a value can also name another variable or the checkout.
    pub(crate) fn env(&self, env: &Env, faults: &mut Vec<Diagnostic>) -> BTreeMap<String, Text> {
        let mut made = BTreeMap::new();
        for (key, at) in env {
            let value = expand(&at.value, |name| match self.args.get(name) {
                Some(value) => Ok(value.value.clone()),
                None if name == PROJECT => Ok(CHECKOUT.to_owned()),
                None => match env.get(name).filter(|_| name != key) {
                    Some(other) if !other.value.contains(['{', '}']) => Ok(other.value.clone()),
                    Some(_) => Err(format!("`{{{name}}}` has a value with braces itself")),
                    None => Err(unknown(name)),
                },
            });
            match value {
                Ok(value) => drop(made.insert(key.clone(), placed(at, value))),
                Err(why) => faults.push(at.diagnostic(&codes::config::BAD_VALUE, why)),
            }
        }
        made
    }
}

fn unknown(name: &str) -> String {
    format!("nothing gives `{{{name}}}` a value; `args` can. A brace itself is `{{{{` or `}}}}`")
}
