//! `.fastgate/skip.yaml`: a list of tests that are skipped until a date.

use super::words::Text;
use crate::config::de::Sourced;
use crate::config::keys::skip::EndDate;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;

/// One test that is skipped until a date. Every run that would have run it says so.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Skip {
    /// The test's whole name, exactly as fastgate prints it. No part of a name and no pattern.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub case: Text,
    /// The group that the test is in, such as `api.unit`. Normal: the only one of the project.
    pub check: Option<Text>,
    /// Why it does not run. Every run prints it.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub reason: Text,
    /// The day from which it runs again, such as `2027-03-01`. The day begins at 00:00 UTC.
    pub until: Sourced<EndDate>,
    /// Who brings it back. Normal: none.
    pub owner: Option<Text>,
}
