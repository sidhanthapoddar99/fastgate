use super::{Kind, Waived, lends};
use crate::runview::verdict::single_line;
use fastgate_diag::findings::UnitResult;
use fastgate_workspace::config::Loaded;
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// One line for what a rung left unchecked on purpose, or nothing when it left nothing out.
/// Names and paths print on one line.
pub(in crate::commands) fn waived_text(kind: &str, waived: &[Waived]) -> String {
    const SHOWN: usize = 3;
    if waived.is_empty() {
        return String::new();
    }
    let shown: Vec<_> = (waived.iter().take(SHOWN))
        .map(|w| format!("{} via {}", single_line(&w.path), single_line(&w.rule)))
        .collect();
    let mut what = shown.join(", ");
    if waived.len() > SHOWN {
        what.push_str(&format!(" and {} more", waived.len() - SHOWN));
    }
    format!(
        "  {kind} · intentionally unchecked {} ({what})\n",
        waived.len()
    )
}

/// One line per unit of another rung that a lone command ran, because it does this rung's work too.
pub(in crate::commands::native_check) fn stand_in_text(
    kind: Kind,
    loaded: &Loaded,
    results: &[UnitResult],
) -> String {
    let names = results.iter().map(UnitResult::name);
    names
        .filter(|name| lends(loaded, name, kind))
        .map(|name| format!("  `{}` does the {} too\n", single_line(name), kind.name()))
        .collect()
}

/// One line per borrowed unit: what the rung took from it. Names and paths print on one line.
pub(in crate::commands) fn credit_text(
    kind: &str,
    credited: &BTreeMap<String, Vec<String>>,
) -> String {
    const SHOWN: usize = 3;
    let mut text = String::new();
    for (unit, paths) in credited {
        let mut what = match paths.len() {
            0 => "every module it checked".to_owned(),
            _ => {
                let shown: Vec<_> = paths.iter().take(SHOWN).map(|p| single_line(p)).collect();
                shown.join(", ")
            }
        };
        if paths.len() > SHOWN {
            let _ = write!(what, " and {} more", paths.len() - SHOWN);
        }
        let unit = single_line(unit);
        let _ = writeln!(text, "  {kind} took `{unit}`'s pass for {what}");
    }
    text
}
