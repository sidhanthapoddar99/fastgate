//! What a service of `.fastgate/resources/` has beside the life of a resource: the values that it asks
//! for, the variables that its commands see, and the names that reach the tests.
//!
//! One service has a definition for each way that a group of tests asks for it, such as as it is and
//! with a copy for each test. What the commands do is the same in all of them, so they share one
//! running service.

use super::resource::ResourceDef;
use crate::config::de::Sourced;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// When a group of tests needs the service fresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refresh {
    /// Once in a run, before the first group that uses it.
    #[default]
    Run,
    /// Once before this group, which then has the service alone.
    Group,
    /// A copy for each test.
    EachTest,
}

/// The part of a [`ResourceDef`] that only a service has.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServiceDef {
    /// What people call it: the name of its file and its own, such as `database.postgres`.
    pub name: String,
    pub refresh: Refresh,
    /// The variables whose values fastgate chooses once, when the service starts.
    pub request: BTreeMap<String, Sourced<super::recipe::Requested>>,
    pub env: BTreeMap<String, Sourced<String>>,
    pub args: BTreeMap<String, String>,
    /// The only names that reach the tests.
    pub export: Vec<Sourced<String>>,
    /// One call of `refresh` makes many copies.
    pub several: bool,
    /// How many tests of all groups and runs may use it at the same time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_once: Option<NonZeroU32>,
    /// How many tests of this group may, in all runs that share the service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_at_once: Option<NonZeroU32>,
    /// The definitions of the services that start before it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<Sourced<String>>,
    /// Whether it says what its commands open, also when that is nothing. A pass counts the files
    /// that follow from it, and not the answer.
    #[serde(skip)]
    pub has_reads: bool,
    /// Files that its commands write into the project, so only this checkout can use it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<Sourced<String>>,
    /// The folder where its commands start, from the project's main folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<Sourced<String>>,
    /// The variables of the shell that its commands see too. Their values count.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    /// The time of all its commands of one phase, in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_ms: Option<u64>,
}

/// The name of the full path of the checkout in `{project}`. It never counts for a pass.
pub const PROJECT: &str = "project";

/// What a `{name}` without a value says.
pub(crate) fn no_value(name: &str) -> String {
    format!("nothing is called `{name}` here")
}

impl ServiceDef {
    /// The value of each name that `{NAME}` can have in its commands: `given`, its `args` and its
    /// `env`, whose texts can name one another. An error says which text has none, and why.
    pub fn values(
        &self,
        given: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, String>, (String, String)> {
        let mut known = given.clone();
        let env = self.env.iter().map(|(name, text)| (name, &text.value));
        let texts: BTreeMap<_, _> = self.args.iter().chain(env).collect();
        for name in texts.keys() {
            resolve(name, &texts, &mut known, &mut Vec::new())
                .map_err(|why| ((*name).clone(), why))?;
        }
        Ok(known)
    }

    /// `text` with each `{name}` whose value is known before the service starts. The others stay as
    /// they are written, such as a port that it asks for.
    pub fn filled(&self, project: &str, text: &str) -> String {
        self.fill(project, text, &mut Vec::new())
    }

    fn fill<'a>(&'a self, project: &str, text: &'a str, open: &mut Vec<&'a str>) -> String {
        let filled = super::words::expand(text, |name| {
            let env = self.env.get_key_value(name);
            let env = env.map(|(name, text)| (name, &text.value));
            Ok(match self.args.get_key_value(name).or(env) {
                _ if name == PROJECT => project.to_owned(),
                Some((name, text)) if !open.contains(&name.as_str()) => {
                    open.push(name);
                    let value = self.fill(project, text, open);
                    open.pop();
                    value
                }
                _ => format!("{{{name}}}"),
            })
        });
        filled.unwrap_or_else(|_| text.to_owned())
    }

    /// Whether `{name}` has a value here.
    pub fn knows(&self, name: &str) -> bool {
        name == PROJECT
            || self.args.contains_key(name)
            || self.env.contains_key(name)
            || self.request.contains_key(name)
    }

    /// How many tests of one group may use it at the same time.
    pub fn places(&self) -> Option<NonZeroU32> {
        self.at_once.into_iter().chain(self.group_at_once).min()
    }
}

fn resolve(
    name: &str,
    texts: &BTreeMap<&String, &String>,
    known: &mut BTreeMap<String, String>,
    open: &mut Vec<String>,
) -> Result<String, String> {
    if let Some(value) = known.get(name) {
        return Ok(value.clone());
    }
    let text = texts.get(&name.to_owned()).ok_or_else(|| no_value(name))?;
    if open.iter().any(|outer| outer == name) {
        return Err(format!("`{name}` needs its own value"));
    }
    open.push(name.to_owned());
    let value = super::words::expand(text, |inner| resolve(inner, texts, known, open))?;
    open.pop();
    known.insert(name.to_owned(), value.clone());
    Ok(value)
}

/// What a service needs of memory when none of its commands starts anything that stays.
const NOTHING_STARTED: u64 = 1 << 20;

/// What a service that starts something gets when the machine's settings do not say it.
const STARTED: u64 = 3 << 30;

impl ResourceDef {
    /// The definition without what a group asks of it: what its running service was made with.
    fn made_with(&self) -> Option<Self> {
        let mut made = self.clone();
        made.share = Default::default();
        let service = made.service.as_mut()?;
        service.refresh = Refresh::default();
        (service.at_once, service.group_at_once, service.limit_ms) = (None, None, None);
        Some(made)
    }

    /// The text of [`Self::made_with`], which two definitions of one running service share.
    pub fn made(&self) -> Option<String> {
        serde_json::to_string(&self.made_with()?).ok()
    }

    /// What one running service is charged, when `set` is what the machine's settings say.
    pub(super) fn service_memory(&self, set: Option<u64>) -> Option<u64> {
        self.service.as_ref()?;
        Some(match self.prepare.is_empty() {
            true => NOTHING_STARTED,
            false => set.unwrap_or(STARTED),
        })
    }

    /// Whether each test gets a copy of its own.
    pub fn each_test(&self) -> bool {
        let service = self.service.as_ref();
        service.is_some_and(|service| service.refresh == Refresh::EachTest)
    }

    /// Whether each `refresh` makes data of its own, beside what others use. Only then can runs
    /// share the service while one of them asks for it fresh.
    pub fn copies_itself(&self) -> bool {
        let each = |service: &ServiceDef| service.several || service.refresh == Refresh::EachTest;
        self.service.as_ref().is_some_and(each) || !self.stop.is_empty()
    }
}

impl crate::config::Loaded {
    pub fn service(&self, name: &str) -> Option<&ServiceDef> {
        self.project.resource.get(name)?.value.service.as_ref()
    }

    /// What people call the resource or service `name`.
    pub fn shown<'a>(&'a self, name: &'a str) -> &'a str {
        self.service(name).map_or(name, |service| &service.name)
    }

    /// One name for all definitions of the service behind `name`, so a run counts it once.
    pub fn one_name<'a>(&'a self, name: &'a str) -> &'a str {
        let resources = &self.project.resource;
        let Some(made) = resources.get(name).and_then(|def| def.value.made()) else {
            return name;
        };
        let same = resources
            .iter()
            .find(|(_, def)| def.value.made().as_ref() == Some(&made));
        same.map_or(name, |(first, _)| first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Sourced<String> {
        Sourced::default_value(value.to_owned())
    }

    #[test]
    fn values_can_name_one_another_but_not_themselves() {
        let service = ServiceDef {
            args: [("seed".into(), "small".into())].into(),
            env: [
                ("URL".into(), text("http://127.0.0.1:{PORT}/{seed}")),
                ("ALL".into(), text("{URL}?{{x}}")),
            ]
            .into(),
            ..ServiceDef::default()
        };
        let given = [("PORT".to_owned(), "81".to_owned())].into();
        let values = service.values(&given).unwrap();
        assert_eq!(values["ALL"], "http://127.0.0.1:81/small?{x}");
        assert!(service.values(&BTreeMap::new()).is_err());

        let circle = ServiceDef {
            env: [("A".into(), text("{B}")), ("B".into(), text("{A}"))].into(),
            ..ServiceDef::default()
        };
        assert!(circle.values(&BTreeMap::new()).is_err());
    }
}
