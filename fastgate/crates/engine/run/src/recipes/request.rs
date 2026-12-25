//! The values that a block gets for as long as it runs: a free port, a name, an empty folder.

use fastgate_workspace::config::{Block, Requested};
use std::collections::BTreeMap;
use std::path::Path;

/// One value of each kind that the block asks for, by the variable that gets it. `folder` is where
/// its folders go.
pub(super) fn values(block: &Block, folder: &Path) -> Result<BTreeMap<String, String>, String> {
    let value = |(name, kind): (&String, &Requested)| {
        let value = match kind {
            Requested::Port => port()?,
            Requested::Name => format!("fastgate-{}", unique()?),
            Requested::Folder => {
                let path = folder.join(format!("folder-{}", unique()?));
                std::fs::create_dir(&path)
                    .map_err(|why| format!("no folder for `{name}`: {why}"))?;
                path.into_os_string()
                    .into_string()
                    .map_err(|_| "a folder's path is no text")?
            }
        };
        Ok((name.clone(), value))
    };
    block.request.iter().map(value).collect()
}

/// Deletes the folders that were given out. Ports and names end with their users.
pub(super) fn give_back(given: &BTreeMap<String, String>, block: &Block) {
    for (name, _) in block
        .request
        .iter()
        .filter(|(_, kind)| **kind == Requested::Folder)
    {
        if let Some(path) = given.get(name) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn port() -> Result<String, String> {
    let free = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|at| at.local_addr());
    free.map(|at| at.port().to_string())
        .map_err(|why| format!("no free port: {why}"))
}

/// A word that nobody else on this computer uses.
fn unique() -> Result<String, String> {
    let made = tempfile::Builder::new().prefix("").rand_bytes(12).tempdir();
    let made = made.map_err(|why| format!("no name of its own: {why}"))?;
    let name = made.path().file_name().and_then(|name| name.to_str());
    Ok(name.unwrap_or_default().to_lowercase())
}
