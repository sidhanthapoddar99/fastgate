//! Native config inheritance, followed for input-change checks. Each tool's module reads its own
//! configs' `extends`; this follows the chain to its end.

use super::{js, python};
use fastgate_workspace::check::Tool;
use std::path::{Path, PathBuf};

/// The longest config file read; a longer one is not a config.
pub(crate) const MAX_CONFIG: usize = 4 * 1024 * 1024;

/// How many configs one chain may hold before it is taken for a loop.
pub(crate) const MAX_CHAIN: usize = 32;

#[derive(Default)]
pub(crate) struct Chain {
    pub(crate) used: Vec<PathBuf>,
    pub(crate) missing: Vec<PathBuf>,
    /// Resolution metadata is watched but is not itself an inherited config.
    pub(crate) manifests: std::collections::BTreeSet<PathBuf>,
    /// The config that was read last, so a fault can name it.
    pub(crate) at: Option<PathBuf>,
}

/// Collects the inherited configs and absent preferred spellings that affect resolution.
pub(crate) fn extended(
    tool: Tool,
    config: &Path,
    explicit: bool,
    chain: &mut Chain,
) -> Result<(), String> {
    if !(python::configs::follows(tool, config) || js::configs::follows(tool, config, explicit)) {
        return Ok(());
    }
    let mut queue = vec![config.to_path_buf()];
    while let Some(path) = queue.pop() {
        if chain.used.len() > MAX_CHAIN {
            return Err(format!("more than {MAX_CHAIN} configs extend each other"));
        }
        chain.at = Some(path.clone());
        let Some(text) = read(&path)? else {
            if path == config && !explicit {
                continue;
            }
            return Err("the file is missing".into());
        };
        let next = match python::configs::extends(tool, &path, &text)
            .or_else(|| js::configs::extends(tool, &path, &text, chain))
        {
            Some(next) => next?,
            None => Vec::new(),
        };
        for p in next {
            if !chain.used.contains(&p) {
                chain.used.push(p.clone());
                queue.push(p);
            }
        }
    }
    Ok(())
}

pub(crate) fn read(path: &Path) -> Result<Option<String>, String> {
    match fastgate_base::fs::regular::read(path, MAX_CONFIG) {
        Ok(Some(bytes)) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "not UTF-8".to_owned()),
        Ok(None) => Ok(None),
        Err(e) => Err(format!("{e:?}")),
    }
}

pub(crate) fn strings(a: &jsonc_parser::JsonArray<'_>) -> Vec<String> {
    a.iter()
        .filter_map(|v| match v {
            jsonc_parser::JsonValue::String(s) => Some(s.to_string()),
            _ => None,
        })
        .collect()
}

/// `to` as a path from the folder of `config`.
pub(crate) fn beside(config: &Path, to: &str) -> PathBuf {
    if let (Some(rest), Some(home)) = (to.strip_prefix("~/"), std::env::var_os("HOME")) {
        return PathBuf::from(home).join(rest);
    }
    let path = config.parent().unwrap_or(Path::new("/")).join(to);
    if path
        .components()
        .any(|p| p == std::path::Component::ParentDir)
    {
        return fastgate_diag::findings::finding::lexical(&path);
    }
    path
}
