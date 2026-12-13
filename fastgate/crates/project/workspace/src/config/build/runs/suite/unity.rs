//! Unity's own keys.

use super::{Rules, SuiteTool};
use crate::config::keys::target::TargetDef;

pub(super) const RULES: Rules = Rules {
    keys: &["cwd", "executable", "mode"],
    owned: &[],
};

pub(super) fn tool(def: &TargetDef) -> SuiteTool {
    SuiteTool::Unity {
        mode: def.mode.unwrap_or_default(),
    }
}
