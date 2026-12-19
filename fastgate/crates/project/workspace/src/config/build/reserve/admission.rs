//! Keep the machine's policy separate from the requesting command's private settings.
use super::Reserve;
use crate::config::de::{self, Sink};
use crate::config::keys::options::{FlagValue, flag_layer};
use crate::config::load::{Layer, LayerKind};
use crate::config::tree::Node;
use fastgate_diag::{Diagnostic, codes};

#[derive(Debug, Clone)]
pub struct AdmissionReserve {
    pub effective: Reserve,
    pub machine: Option<Reserve>,
}

impl AdmissionReserve {
    pub(in crate::config) fn from_layers(layers: &[Layer]) -> Result<Self, Vec<Diagnostic>> {
        let mut home = None;
        let mut flags = None;
        for layer in layers {
            if matches!(layer.kind, LayerKind::Global | LayerKind::Reserve)
                && let Some(node) = layer.tree.at(&["reserve"])
            {
                if layer.file.is_some() {
                    home = Some(node);
                } else {
                    flags = Some(node);
                }
            }
        }
        let base = home.map(read).transpose()?.unwrap_or_default();
        Self::resolve(base, flags)
    }

    /// A queue command can run outside a project. It accepts reserve flags only.
    pub fn for_queue(base: Reserve, args: &[FlagValue]) -> Result<Self, Vec<Diagnostic>> {
        let (mut tree, faults) = flag_layer(args);
        if !faults.is_empty() {
            return Err(faults);
        }
        let entry = tree.take(&["reserve"]);
        if !tree.is_empty_table() {
            return Err(vec![Diagnostic::error(
                &codes::config::BAD_SET,
                "queue exec only accepts reserve.cpu, reserve.memory and reserve.memory-floor",
            )]);
        }
        Self::resolve(base, entry.as_ref().map(|e| &e.node))
    }

    fn resolve(base: Reserve, flags: Option<&Node>) -> Result<Self, Vec<Diagnostic>> {
        let Some(node) = flags else {
            return Ok(Self {
                effective: base,
                machine: None,
            });
        };
        let fields = read(node)?;
        let mut effective = base.clone();
        if node.at(&["cpu"]).is_some() {
            effective.cpu = fields.cpu;
        }
        if fields.memory.is_some() {
            effective.memory = fields.memory;
        }
        if node.at(&["memory-floor"]).is_some() {
            effective.memory_floor = fields.memory_floor;
        }
        Ok(Self {
            effective,
            machine: Some(base),
        })
    }
}

fn read(node: &Node) -> Result<Reserve, Vec<Diagnostic>> {
    let sink = Sink::default();
    de::read(node, "reserve", &sink).ok_or_else(|| sink.into_diagnostics())
}
