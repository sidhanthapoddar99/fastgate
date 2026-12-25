//! Which tests of a Rust target run, by their names.

use super::{RustTargets, TargetDef, case_prefixes};
use crate::config::de::Sourced;
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
use serde::Serialize;

/// What a target says of the names of its tests, beside its modules in
/// [`super::RustTest::case_prefixes`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Names {
    /// A test whose name holds one of these runs, as one of the target's modules does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// A test of one of these modules, which end in `::`, or whose name holds one of the others,
    /// does not run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
}

impl Names {
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty() && self.except.is_empty()
    }

    /// Whether the target runs a test. `module` says whether it is in one of the target's modules,
    /// or `None` where the target names none.
    pub fn select(&self, name: &str, module: Option<bool>) -> bool {
        let part = || self.parts.iter().any(|part| name.contains(part.as_str()));
        let all = module.is_none() && self.parts.is_empty();
        !self.leaves_out(name) && (all || module == Some(true) || part())
    }

    pub fn leaves_out(&self, name: &str) -> bool {
        let matches = |entry: &String| match is_module(entry) {
            true => name.starts_with(entry.as_str()),
            false => name.contains(entry.as_str()),
        };
        self.except.iter().any(matches)
    }

    /// The parts of names that it leaves out, which a doctest has as well. Its modules are those of
    /// the test programs.
    pub fn parts_left_out(&self) -> impl Iterator<Item = &String> {
        self.except.iter().filter(|entry| !is_module(entry))
    }
}

fn is_module(entry: &str) -> bool {
    entry.ends_with("::")
}

pub(super) fn read(def: &TargetDef, targets: &RustTargets, faults: &mut Vec<Diagnostic>) -> Names {
    let doc_only = def.doc.as_ref().is_some_and(|doc| doc.value) && targets.is_default();
    for entry in &def.except {
        let why = match is_module(&entry.value) {
            _ if entry.value.is_empty() => "every name holds an empty text",
            true if doc_only => "a doctest is in no module here; write a part of its name",
            true if !case_prefixes::module(&entry.value) => {
                "a module is a path such as `api::read::`"
            }
            _ => continue,
        };
        faults.push(entry.diagnostic(&BAD_VALUE, why));
    }
    let texts = |entries: &[Sourced<String>]| {
        let texts = entries.iter().map(|entry| entry.value.clone());
        texts.collect()
    };
    Names {
        parts: texts(&def.only),
        except: texts(&def.except),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_runs_when_one_entry_picks_it_and_none_leaves_it_out() {
        let texts = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect();
        for (parts, except, name, module, runs) in [
            (&[][..], &[][..], "api::one", None, true),
            (&[], &[], "api::one", Some(true), true),
            (&[], &[], "api::one", Some(false), false),
            (&["one", "two"], &[], "api::two", None, true),
            (&["one", "two"], &[], "api::six", None, false),
            (&["one"], &[], "api::six", Some(true), true),
            (&["one"], &[], "db::one", Some(false), true),
            (&["one"], &[], "db::six", Some(false), false),
            (&["one"], &["slow"], "api::one_slow", None, false),
            (&[], &["api::"], "api::one", Some(true), false),
            (&[], &["api::"], "web_api::one", None, true),
        ] {
            let said = format!("{parts:?} without {except:?}: {name} {module:?}");
            let (parts, except) = (texts(parts), texts(except));
            let names = Names { parts, except };
            assert_eq!(names.select(name, module), runs, "{said}");
        }
    }
}
