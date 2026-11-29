//! A unit's cache key: the tool, its version, every word that can change a finding, and the digest
//! of every file and config the tool reads, each under a name every worktree of the project shares.
//! The thread limit and the order of the cores are left out, because they change no finding.

use super::Ctx;
use crate::tool::{Argv, Tool};
use crate::unit::Unit;
use fast_gate_findings::{Digest, KeyBuilder};

/// The key of everything but the files a formatter checks one at a time.
/// `inputs` are the digests the key covers, each under its path: every input for a unit kept whole,
/// and only the configs for a formatter's files, each of which adds its own.
pub fn base(
    unit: &Unit,
    ctx: &Ctx<'_>,
    version: &str,
    argv: &Argv,
    inputs: &[(&str, &Digest)],
) -> KeyBuilder {
    let mut b = KeyBuilder::default()
        .part("tool", unit.tool.name().as_bytes())
        .part("version", version.as_bytes())
        .part("root", unit.root.as_bytes())
        .part("launcher", unit.launcher.join("\0").as_bytes())
        .part("words", argv.key_words(&unit.args).join("\0").as_bytes())
        .part("mode", format!("{:?}", ctx.mode).as_bytes());
    // A folder outside the project differs between machines and worktrees, so it is named by its
    // place from the project outward, which the same layout shares.
    let mut outside: Vec<&(&str, &Digest)> =
        inputs.iter().filter(|(p, _)| p.starts_with('/')).collect();
    outside.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
    for (i, (p, d)) in outside.iter().enumerate() {
        let name = p.rsplit('/').next().unwrap_or(p);
        b = b.part(&format!("outside/{i}/{name}"), d.as_str().as_bytes());
    }
    for (p, d) in inputs.iter().filter(|(p, _)| !p.starts_with('/')) {
        b = b.part(p, d.as_str().as_bytes());
    }
    if unit.tool == Tool::Ruff {
        // Ruff tells first-party modules from others by the folders beside a file, so the names of
        // every project file under the unit are part of its answer.
        let names: Vec<&str> = ctx
            .project_files
            .iter()
            .filter(|f| unit.from_root(f).is_some())
            .map(String::as_str)
            .collect();
        b = b.part("tree", names.join("\0").as_bytes());
    }
    b
}

/// The key of one file a formatter checks alone.
pub fn file(base: &KeyBuilder, path: &str, digest: &Digest) -> Digest {
    base.clone()
        .part("file", path.as_bytes())
        .part("content", digest.as_str().as_bytes())
        .finish()
}
