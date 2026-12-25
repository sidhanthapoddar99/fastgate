//! Keep the machine's policy separate from the requesting command's private settings.
use super::Reserve;
use crate::config::de::{self, Sink};
use crate::config::keys::set::{Set, reserve};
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
                    if layer.kind == LayerKind::Reserve || home.is_none() {
                        home = Some(node);
                    }
                } else {
                    flags = Some(node);
                }
            }
        }
        let base = home.map(read).transpose()?.unwrap_or_default();
        Self::resolve(base, flags)
    }

    /// A queue command can run outside a project, so of `--set` it takes a reserve only.
    pub fn for_queue(base: Reserve, given: &[String]) -> Result<Self, Vec<Diagnostic>> {
        let sets: fastgate_diag::Result<Vec<Set>> =
            given.iter().map(|raw| Set::parse(raw)).collect();
        let sets = sets.map_err(|fault| vec![*fault])?;
        if !sets.iter().all(Set::is_reserve) {
            return Err(vec![Diagnostic::error(
                &codes::config::BAD_SET,
                "queue exec only accepts reserve.cpu, reserve.memory and reserve.memory-floor",
            )]);
        }
        let (tree, mut faults) = reserve(&sets);
        faults.extend(crate::config::build::check::global_layer(&tree));
        if !faults.is_empty() {
            return Err(faults);
        }
        Self::resolve(base, tree.at(&["reserve"]))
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
