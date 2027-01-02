//! A recipe may move private build files. Every check still needs a stable path to its inputs.
use super::{Block, Paths, ProjectFile};
use crate::select::chosen::Chosen;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

impl Block {
    /// Check the disk destination again at launch, since a preceding step may have made a link.
    pub fn ram_directory(&self, root: &Path) -> Result<PathBuf, String> {
        let name = self
            .ram_folder
            .as_deref()
            .ok_or("no RAM folder requested")?;
        let value = self
            .env
            .get(name)
            .ok_or_else(|| format!("give `{name}` a directory in the block's `env`"))?;
        if self.args.contains_key(name) || self.request.contains_key(name) || name == "project" {
            return Err(format!("reserve `{name}` for the RAM folder alone"));
        }
        let (base, path) = match value.strip_prefix("{project}/") {
            Some(path) => ("", path),
            None => (self.root.as_str(), value.as_str()),
        };
        if path.is_empty()
            || path.contains(['{', '}', '\\', '\0'])
            || path.starts_with('~')
            || Path::new(path)
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(format!(
                "give `{name}` a dedicated directory inside the checkout, such as `{{project}}/target/work`"
            ));
        }
        let folder = Path::new(base).join(path);
        if folder.starts_with(".git") || folder.starts_with(".fastgate") {
            return Err("the RAM folder cannot hold repository or fastgate settings".into());
        }
        check_components(root, &folder)?;
        Ok(folder)
    }
}

fn check_components(root: &Path, relative: &Path) -> Result<(), String> {
    let mut current = root.to_owned();
    for component in relative.components() {
        current.push(component);
        match current.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() && !metadata.is_symlink() => {}
            Ok(_) => {
                return Err(format!(
                    "the RAM folder needs a real directory without links at {}",
                    current.display()
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(format!(
                    "cannot verify the RAM folder at {}: {e}",
                    current.display()
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn validate(
    file: &ProjectFile,
    blocks: &BTreeMap<String, Block>,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) {
    let mut slots: Vec<(&str, PathBuf)> = Vec::new();
    for (name, block) in blocks {
        let def = &file.recipe[name].value;
        let Some(at) = &def.ram_folder else { continue };
        let bad = |why: String| at.diagnostic(&codes::config::BAD_VALUE, why);
        if def.export.iter().any(|key| key.value == at.value) {
            faults.push(bad(format!(
                "a disposable RAM folder cannot export `{}`",
                at.value
            )));
        }
        let folder = match block.ram_directory(Path::new(paths.root_text())) {
            Ok(folder) => folder,
            Err(why) => {
                faults.push(bad(why));
                continue;
            }
        };
        if let Some((other, _)) = slots
            .iter()
            .find(|(_, p)| folder.starts_with(p) || p.starts_with(&folder))
        {
            faults.push(bad(format!(
                "the RAM folders of `{other}` and `{name}` overlap"
            )));
        }
        slots.push((name, folder));
    }
    if slots.is_empty() {
        return;
    }
    for (other, block) in blocks {
        let Some(writes) = Chosen::new(&block.writes, other, &mut Vec::new()) else {
            continue;
        };
        for (name, folder) in &slots {
            let folder = folder.to_string_lossy().replace('\\', "/");
            if writes.holds(&folder) || writes.can_hold_below(&folder) {
                let why = format!(
                    "the RAM folder of `{name}` overlaps the published `writes` of `{other}`"
                );
                faults.push(file.recipe[*name].child_diagnostic(
                    "ram-folder",
                    &codes::config::BAD_VALUE,
                    why,
                ));
            }
        }
    }
}
