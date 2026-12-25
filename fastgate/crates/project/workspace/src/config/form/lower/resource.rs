//! From the files in `resources/` to the services of the model.

use crate::config::de::Sourced;
use crate::config::form::keys::resource::Resource;
use crate::config::form::keys::words::{ResourceUse, Texts};
use crate::config::keys::resource::ResourceDef;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;

/// Every resource of the project, by the name of its file.
pub(crate) type Files = BTreeMap<String, Sourced<Resource>>;

/// What each check wants, by the check's name.
pub(crate) type Uses = BTreeMap<String, Vec<Sourced<ResourceUse>>>;

/// The services of the model, and which of them each check uses.
#[derive(Debug, Default)]
pub(crate) struct Services {
    pub(crate) defs: BTreeMap<String, Sourced<ResourceDef>>,
    pub(crate) of: BTreeMap<String, Texts>,
}

/// One definition for each way that a check wants a service.
pub(crate) fn services(_files: &Files, uses: &Uses, faults: &mut Vec<Diagnostic>) -> Services {
    let why = "services in this form are not built yet in this version";
    let uses = uses.values().flatten();
    faults.extend(uses.map(|at| at.diagnostic(&codes::config::BAD_VALUE, why)));
    Services::default()
}
