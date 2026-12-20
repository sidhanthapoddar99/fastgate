//! The project-owned service definition, independent of any running instance.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Container,
}

/// One self-contained service. The file stem gives its name.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ResourceDef {
    pub kind: Kind,
    /// Prebuilt image reference.
    #[cfg_attr(feature = "schema", schemars(extend("pattern" = "^[A-Za-z0-9][A-Za-z0-9._/:@-]*$")))]
    pub image: Sourced<String>,
    /// TCP port inside the container. Docker assigns the host port.
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 65535)))]
    pub port: Sourced<u16>,
    pub health: Sourced<Health>,
    /// Replace the image command, retaining its entrypoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub command: Option<Sourced<Vec<String>>>,
    /// Literal environment inside the container.
    #[serde(default)]
    pub container_env: BTreeMap<String, Sourced<String>>,
    /// Test variables. Only {host}, {port} and {endpoint} expand.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("additionalProperties" = {
        "type": "string", "pattern": r"^([^{}]|\{(host|port|endpoint)\})*$"
    })))]
    pub env: BTreeMap<String, Sourced<String>>,
}

/// Exactly one readiness probe on the published port.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(extend("oneOf" = [{"required":["tcp"]},{"required":["http"]}])))]
pub struct Health {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(extend("const" = true)))]
    pub tcp: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(extend("pattern" = r"^/($|[^/#\\\s][^#\\\s]*$)")))]
    pub http: Option<String>,
    /// Defaults to 30s, bounded by the run deadline.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1), regex(pattern = fastgate_base::duration::PATTERN)))]
    pub timeout: Option<Sourced<String>>,
}

/// Machine-wide cap, separate from the image and the consumer's environment.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Limits {
    /// A positive binary size such as 512MiB. Defaults to 1GiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(regex(
            pattern = r"^([1-9][0-9]*(\.[0-9]+)?|0\.[0-9]*[1-9][0-9]*)(KiB|MiB|GiB|TiB)$"
        ))
    )]
    pub container_memory: Option<String>,
}

pub(crate) fn memory(text: &str) -> Option<u64> {
    use fastgate_base::amount::{Amount, Unit, parse};
    match parse(text, Unit::Memory).ok()? {
        Amount::Count(bytes) if bytes > 0 => Some(bytes),
        _ => None,
    }
}

impl crate::config::Loaded {
    /// The global layer has already rejected invalid amounts.
    pub fn container_memory(&self) -> u64 {
        self.layers
            .iter()
            .filter(|layer| layer.kind == crate::config::LayerKind::Global)
            .find_map(|layer| layer.tree.at(&["resources", "container-memory"]))
            .and_then(|node| {
                crate::config::de::read::<String>(
                    node,
                    "resources.container-memory",
                    &Default::default(),
                )
            })
            .and_then(|text| memory(&text))
            .unwrap_or(1 << 30)
    }
}
