//! `{name}` in the words of a check. A value of `args` is put in at load, so the check counts the
//! words that it really starts with.

use super::out::placed;
use crate::config::ROOT_WORD;
use crate::config::form::keys::words::{Args, Env, Text};
use crate::config::keys::words::expand;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeSet;

/// The checkout's own path in a word or a variable of the model. The engine puts it in at the start,
/// so a pass counts for every worktree.
const CHECKOUT: &str = ROOT_WORD;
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
        put(text, |name| match self.args.get(name) {
            Some(value) => given(&value.value),
            None if self.later.contains(&name) => Ok(format!("{{{name}}}")),
            None if name == PROJECT => Ok(CHECKOUT.to_owned()),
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

    /// Variables, where a value can also name another variable or the checkout. The ones that name
    /// something of `served`, which a service gives when the tests start, come second.
    pub(crate) fn env(
        &self,
        env: &Env,
        served: &BTreeSet<&str>,
        faults: &mut Vec<Diagnostic>,
    ) -> (Env, Env) {
        let (mut made, mut later) = (Env::new(), Env::new());
        for (key, at) in env {
            if self.waits(&at.value, served) {
                match self.after(&at.value, served) {
                    Ok(value) => drop(later.insert(key.clone(), placed(at, value))),
                    Err(why) => faults.push(at.diagnostic(&codes::config::BAD_VALUE, why)),
                }
                continue;
            }
            let value = put(&at.value, |name| match self.args.get(name) {
                Some(value) => given(&value.value),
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
        (made, later)
    }

    /// Whether `text` names something of `served`.
    pub(crate) fn waits(&self, text: &str, served: &BTreeSet<&str>) -> bool {
        let mut waits = false;
        let read = expand(text, |name| {
            waits |= served.contains(name) && !self.args.contains_key(name);
            Ok(String::new())
        });
        read.is_ok() && waits
    }

    /// `text` with its `args`, for the reading that puts in what the services give.
    fn after(&self, text: &str, served: &BTreeSet<&str>) -> Result<String, String> {
        expand(&doubled(text), |name| match self.args.get(name) {
            // The reading that comes then puts the checkout's path in here too.
            Some(value) => given(&value.value).map(|_| value.value.clone()),
            None if served.contains(name) || name == PROJECT => Ok(format!("{{{name}}}")),
            None => Err(unknown(name)),
        })
    }
}

/// A value of `args`, which can name the checkout and nothing else.
fn given(text: &str) -> Result<String, String> {
    put(text, |name| match name {
        PROJECT => Ok(CHECKOUT.to_owned()),
        _ => Err(unknown(name)),
    })
}

/// `text` with its names in place. Nobody could tell a plain `{root}` in it from the path of the
/// checkout, so it is refused.
fn put(
    text: &str,
    value: impl FnMut(&str) -> Result<String, String>,
) -> Result<String, String> {
    if text.contains(CHECKOUT) && expand(text, |_| Ok(String::new()))?.contains(CHECKOUT) {
        return Err(format!(
            "fastgate cannot tell the plain text `{CHECKOUT}` from the path of the checkout, so let \
             a script write it"
        ));
    }
    expand(text, value)
}

/// `text` with each brace that stands for itself written twice as often.
fn doubled(text: &str) -> String {
    text.replace("{{", "{{{{").replace("}}", "}}}}")
}

fn unknown(name: &str) -> String {
    format!(
        "nothing gives `{{{name}}}` a value; `args`, `request` and the `export` of a service that \
         the check uses can. A brace itself is `{{{{` or `}}}}`"
    )
}
