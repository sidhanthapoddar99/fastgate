//! Bind the exact argv operands of a typechecker that walks directories.

use crate::run::{Ctx, invoke};
use fastgate_workspace::check::Unit;

pub(crate) fn require_covered(
    unit: &Unit,
    supplied: &[Operand],
    files: &[String],
) -> invoke::Result<()> {
    if supplied.iter().any(|operand| !operand.covered(files)) {
        return Err(invoke::unreadable(
            unit,
            "the report omitted a supplied operand",
        ));
    }
    Ok(())
}

pub(crate) enum Operand {
    File(String),
    Directory(String),
}

impl Operand {
    fn covered(&self, files: &[String]) -> bool {
        match self {
            Self::File(name) => files.binary_search(name).is_ok(),
            Self::Directory(name) => files.iter().any(|file| {
                name.is_empty()
                    || file
                        .strip_prefix(name)
                        .is_some_and(|tail| tail.starts_with('/'))
            }),
        }
    }
}

/// Record the actual argv operands and their file kinds before the checker can change them.
pub(crate) fn supplied_operands(
    unit: &Unit,
    ctx: &Ctx<'_>,
    given: &[String],
) -> invoke::Result<Vec<Operand>> {
    given
        .iter()
        .map(|word| {
            let operand = fastgate_diag::findings::finding::lexical(&unit.cwd(ctx.root).join(word));
            let relative = operand
                .strip_prefix(ctx.root)
                .map_err(|_| invoke::unreadable(unit, "an operand is outside the project"))?;
            let name = fastgate_diag::findings::finding::slashed(relative);
            if name.is_empty() {
                return Ok(Operand::Directory(name));
            }
            let metadata = fastgate_base::fs::inspect::metadata(ctx.root, relative)
                .map_err(|_| invoke::unreadable(unit, "an operand could not be inspected"))?;
            match metadata {
                Some(entry) if entry.is_file() => Ok(Operand::File(name)),
                Some(entry) if entry.is_symlink() && operand.is_file() => Ok(Operand::File(name)),
                Some(entry) if entry.is_dir() => Ok(Operand::Directory(name)),
                _ => Err(invoke::unreadable(
                    unit,
                    "an operand does not name a regular file or directory",
                )),
            }
        })
        .collect()
}
