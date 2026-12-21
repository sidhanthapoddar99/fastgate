//! Resource input and interpreter evidence shared by preparation and cleanup.
use fastgate_base::fs::{inspect, regular};
use fastgate_cache::declared;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const CHANGED: &str = "cannot verify resource inputs or tools";

pub(super) type Tools = BTreeMap<PathBuf, Option<inspect::Identity>>;

pub(super) fn chain(
    root: &Path,
    tool: &str,
    env: &BTreeMap<String, String>,
) -> Result<Tools, String> {
    let search = env.get("PATH").ok_or(CHANGED)?;
    let mut first = true;
    let chain =
        declared::interpreter_chain(tool, Instant::now() + Duration::from_secs(10), |name| {
            if !first && Path::new(name).starts_with(root) {
                return Err(fastgate_cache::Unkeyable::new(
                    "absolute checkout interpreter".into(),
                ));
            }
            first = false;
            declared::program(root, search.as_ref(), name, &|_, _| {
                Err("use a fixed resource tool".into())
            })
        })
        .map_err(|_| "cannot reproduce the resource program or interpreter")?;
    chain
        .into_iter()
        .map(|path| {
            let real = fastgate_base::path::resolve_guarded(&path).ok_or(CHANGED)?;
            if let Ok(relative) = path.strip_prefix(root) {
                if real != path {
                    return Err(CHANGED.into());
                }
                return Ok((relative.to_owned(), None));
            }
            if real.starts_with(root) {
                return Err(CHANGED.into());
            }
            let file = regular::open(&real).map_err(|_| CHANGED)?.ok_or(CHANGED)?;
            let stamp = inspect::Identity::from_file(&file).map_err(|_| CHANGED)?;
            Ok((real, Some(stamp)))
        })
        .collect()
}

pub(super) fn fingerprint(
    root: &Path,
    names: BTreeSet<PathBuf>,
    until: Instant,
    copy: Option<(&Path, bool)>,
) -> Result<String, String> {
    let mut hash = Sha256::new();
    let mut directories = BTreeSet::new();
    for name in names {
        if Instant::now() >= until || fastgate_base::forbidden(&name) {
            return Err(CHANGED.into());
        }
        let Some(meta) = inspect::metadata(root, &name).map_err(|_| CHANGED)? else {
            continue;
        };
        if meta.is_dir() {
            continue;
        }
        let bytes = regular::read(&root.join(&name), 64 * 1024 * 1024)
            .map_err(|_| CHANGED)?
            .ok_or(CHANGED)?;
        if let Some((dir, durable)) = copy {
            let dest = dir.join(&name);
            std::fs::create_dir_all(dest.parent().ok_or(CHANGED)?).map_err(|_| CHANGED)?;
            let mut file = std::fs::File::create_new(&dest).map_err(|_| CHANGED)?;
            use std::io::Write;
            file.write_all(&bytes)
                .and_then(|_| file.set_permissions(meta.permissions()))
                .map_err(|_| CHANGED)?;
            if durable {
                file.sync_all().map_err(|_| CHANGED)?;
                for folder in dest.ancestors().skip(1) {
                    if !directories.insert(folder.to_owned()) || folder == dir {
                        break;
                    }
                }
            }
        }
        hash.update(fastgate_base::fs::file::attributes(&meta).to_le_bytes());
        let path = name.as_os_str().as_encoded_bytes();
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    for folder in directories.into_iter().rev() {
        fastgate_base::fs::atomic::flush_dir(&folder).map_err(|_| CHANGED)?;
    }
    Ok(fastgate_base::hex::encode(hash.finalize()))
}
