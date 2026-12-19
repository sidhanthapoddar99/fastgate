//! Handoff of a selected list of test files to Bun.
use fastgate_base::fs::Beneath;
use std::io::{self, Read};
use std::path::Path;

/// Without a pass lookup (for instance --no-cache), use the same selector
/// on Git's inventory. An empty selection must never become a bare bun test.
pub(in crate::runner) fn selected<'a>(
    ctx: &'a fastgate_run::contract::RunCtx<'_>,
    cwd: &Path,
    spec: &fastgate_workspace::config::keys::target::TestFiles,
) -> Result<std::borrow::Cow<'a, [String]>, String> {
    let selected = match ctx.test_files {
        Some(files) => std::borrow::Cow::Borrowed(files),
        None => {
            let inventory = fastgate_workspace::git::Repo::open_kept(ctx.root)
                .and_then(|repo| repo.first_candidates())
                .map_err(|why| why.cause)?;
            std::borrow::Cow::Owned(spec.select(ctx.root, cwd, &inventory)?)
        }
    };
    let source = spec.directory(ctx.root, cwd);
    if source != cwd {
        verify_copy(&source, cwd, &selected)?;
    }
    Ok(selected)
}

/// A prepared test tree can be stale even with the right filenames. Verify
/// only selected files, and only on fresh launches that use a separate copy.
fn verify_copy(source: &Path, cwd: &Path, files: &[String]) -> Result<(), String> {
    let original = Beneath::open(source).map_err(|e| e.to_string())?;
    let prepared = Beneath::open(cwd).map_err(|e| e.to_string())?;
    for file in files {
        let path = Path::new(file.strip_prefix("./").unwrap_or(file));
        let error = |e: io::Error| format!("could not verify selected file `{file}`: {e}");
        let original = original.open_regular(path).map_err(error)?;
        let prepared = prepared.open_regular(path).map_err(error)?;
        if !same_bytes(original, prepared).map_err(error)? {
            return Err(format!(
                "the prepared test file `{file}` differs from its source. Refresh the prepared copy before running this target"
            ));
        }
    }
    Ok(())
}

fn same_bytes(mut source: std::fs::File, mut copy: std::fs::File) -> io::Result<bool> {
    let mut remaining = source.metadata()?.len();
    if remaining != copy.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = ([0; 16384], [0; 16384]);
    while remaining > 0 {
        let n = remaining.min(a.len() as u64) as usize;
        source.read_exact(&mut a[..n])?;
        copy.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}
