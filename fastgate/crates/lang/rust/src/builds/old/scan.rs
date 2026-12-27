//! The preview and the cleanup make the same choice. Only the latter
//! learns of existing units or changes the record, under the lane lock.

use super::{
    Folder, Rule,
    days::{Days, unit_key},
    versions,
};
use fastgate_base::time::now_ms;
use std::path::{Path, PathBuf};

pub(super) struct Scan {
    pub all: Vec<PathBuf>,
    pub old: Vec<PathBuf>,
}

impl Folder {
    pub(super) fn scan(&self, profile: &Path, rule: Rule, cleaning: bool) -> Scan {
        if profile.parent() == Some(&self.build.join(super::HELPERS)) {
            let old = super::helper_age(profile).is_some_and(|age| age > super::WEEK);
            let all = vec![profile.to_owned()];
            return Scan {
                old: if old { all.clone() } else { Vec::new() },
                all,
            };
        }
        let versions = versions::read(profile);
        let mut scan = Scan {
            all: versions.iter().map(|v| v.path.clone()).collect(),
            old: Vec::new(),
        };
        let Some(lane) = &self.lane else {
            let old = versions::old(versions, now_ms(), rule);
            scan.old = old.into_iter().map(|v| v.path).collect();
            return scan;
        };
        let Ok(relative) = profile.strip_prefix(&self.build) else {
            return scan;
        };
        let mut days = Days::load(lane);
        let mut changed = false;
        for unit in units(profile) {
            let Ok(key) = unit.strip_prefix(&self.build) else {
                continue;
            };
            if !unit_key(key) {
                continue;
            }
            if let Some(days) = &mut days {
                changed |= days.learn(key);
                if days.old(key) {
                    scan.old.push(unit.clone());
                }
            }
            scan.all.push(unit);
        }
        if let Some(mut days) = days {
            scan.old.extend(days.expired(relative, versions));
            if cleaning && (days.prune(relative, &self.build) || changed) && !days.save(lane) {
                scan.old.clear();
            }
        }
        scan
    }
}

fn units(profile: &Path) -> Vec<PathBuf> {
    let root = profile.join("build");
    if !versions::is_folder(&root) {
        return vec![];
    }
    versions::folders(&root)
        .iter()
        .flat_map(|package| versions::folders(package))
        .filter(|unit| {
            let made = |folder: &str| {
                let dir = unit.join(folder);
                versions::is_folder(&dir)
                    && std::fs::symlink_metadata(dir.join("invoked.timestamp"))
                        .is_ok_and(|meta| meta.is_file())
            };
            versions::is_folder(&unit.join("out")) && (made("fingerprint") || made("run"))
        })
        .collect()
}
