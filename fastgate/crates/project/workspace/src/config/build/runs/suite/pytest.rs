//! pytest's own keys.

use super::{Rules, SuiteTool};
use crate::config::keys::target::TargetDef;

pub(super) const RULES: Rules = Rules {
    keys: &["cwd", "paths", "args", "executable", "split"],
    owned: &[],
};

pub(super) fn tool(def: &TargetDef) -> SuiteTool {
    SuiteTool::Pytest {
        split: def.split.as_ref().is_none_or(|split| split.value),
    }
}
