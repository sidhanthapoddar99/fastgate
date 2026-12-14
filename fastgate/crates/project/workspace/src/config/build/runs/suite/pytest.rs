//! pytest's own keys.

use super::{Owned, Rules, SuiteTool};
use crate::config::keys::target::TargetDef;

pub(super) const RULES: Rules = Rules {
    keys: &["cwd", "paths", "args", "executable", "split"],
    owned: &[
        Owned {
            flags: &["--basetemp"],
            why: "every pytest process needs a temporary folder of its own, on a short path",
        },
        Owned {
            flags: &["--collect-only", "--co", "--collectonly"],
            why: "a run that only lists its tests proves nothing",
        },
    ],
};

pub(super) fn tool(def: &TargetDef) -> SuiteTool {
    SuiteTool::Pytest {
        split: def.split.as_ref().is_none_or(|split| split.value),
    }
}
