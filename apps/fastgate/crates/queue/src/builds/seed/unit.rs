mod metadata;

use super::super::tree::open_at;
use super::files::{self, Budget, DIRECTORY};
use super::{Match, Placed, Sources};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, FileType};
use rustix::io::Errno;
use serde_json::Value;
use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

const METADATA: u64 = 16 << 20;
const BUILD_SCRIPT: &str = "build-script-build-script-build";
const RUN_SCRIPT: &str = "run-build-script-build-script-build";

pub(super) struct Paths<'a> {
    donor: &'a str,
    checkout: &'a str,
    receiver: &'a str,
}

impl<'a> Paths<'a> {
    pub fn new(donor: &'a Path, checkout: &'a Path, receiver: &'a Path) -> io::Result<Self> {
        Ok(Self {
            donor: plain(donor)?,
            checkout: plain(checkout)?,
            receiver: plain(receiver)?,
        })
    }
}

fn plain(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|path| {
            !path.contains(|c: char| c.is_whitespace() || matches!(c, '\\' | '$' | '#' | ':'))
        })
        .ok_or(Errno::INVAL.into())
}

pub(super) struct Package<'a> {
    pub name: &'a str,
    pub source: &'a Sources,
    pub paths: &'a Paths<'a>,
    pub matches: &'a Match<'a>,
}

pub(super) struct Unit<'a> {
    root: OwnedFd,
    package: &'a Package<'a>,
    relative: String,
    kind: Kind,
}

enum Kind {
    Library(String),
    BuildScript(u64),
    RunScript(Vec<u64>),
}

impl<'a> Package<'a> {
    pub fn unit(&'a self, folder: &OwnedFd, hash: &str) -> io::Result<Unit<'a>> {
        if !short_hash(hash) {
            return Err(Errno::INVAL.into());
        }
        let root = open_at(folder, Path::new(hash), DIRECTORY)?;
        let fingerprint = open_at(&root, Path::new("fingerprint"), DIRECTORY)?;
        let (name, json) = fingerprint_json(&fingerprint)?;
        if json["rustc"].as_u64() != Some(self.matches.compiler) {
            return Err(Errno::STALE.into());
        }
        let kind = self.kind(&root, &fingerprint, &name, &json, hash)?;
        Ok(Unit {
            root,
            package: self,
            relative: format!("debug/build/{}/{hash}/out", self.name),
            kind,
        })
    }

    fn kind(
        &self,
        root: &OwnedFd,
        fingerprint: &OwnedFd,
        name: &str,
        json: &Value,
        hash: &str,
    ) -> io::Result<Kind> {
        let short = files::read(fingerprint, name, 16)?;
        let short = std::str::from_utf8(&short).map_err(io::Error::other)?;
        if !short_hash(short) {
            return Err(Errno::INVAL.into());
        }
        if name == RUN_SCRIPT {
            let deps = json["deps"].as_array().ok_or(Errno::INVAL)?;
            let scripts = deps
                .iter()
                .filter(|dep| dep[1].as_str() == Some("build_script_build"))
                .filter_map(|dep| dep[3].as_u64())
                .collect::<Vec<_>>();
            if scripts.is_empty() {
                return Err(Errno::INVAL.into());
            }
            return Ok(Kind::RunScript(scripts));
        }
        let (dep_info, kind) = if name == BUILD_SCRIPT {
            let hash = u64::from_str_radix(short, 16).map_err(io::Error::other)?;
            (
                "build_script_build.d".into(),
                Kind::BuildScript(hash.swap_bytes()),
            )
        } else {
            let name = name.strip_prefix("lib-").ok_or(Errno::INVAL)?;
            (
                format!("{name}-{hash}.d"),
                Kind::Library(format!("lib{name}-{hash}.rlib")),
            )
        };
        let out = open_at(root, Path::new("out"), DIRECTORY)?;
        self.check_source(&files::read(&out, &dep_info, METADATA)?)?;
        Ok(kind)
    }

    fn check_source(&self, dep_info: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(dep_info).map_err(io::Error::other)?;
        let source = text
            .lines()
            .next()
            .and_then(|line| line.split_once(": "))
            .and_then(|(_, inputs)| inputs.split_whitespace().next())
            .map(Path::new)
            .ok_or(Errno::INVAL)?;
        if source
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        {
            return Err(Errno::INVAL.into());
        }
        let home = self.matches.cargo_home;
        if self.source.registry
            && let Ok(path) = source.strip_prefix(home.join("registry/src"))
            && path
                .iter()
                .nth(1)
                .and_then(OsStr::to_str)
                .is_some_and(|name| {
                    name.strip_prefix(self.name).is_some_and(|suffix| {
                        suffix.strip_prefix('-').is_some_and(|version| {
                            version.starts_with(|c: char| c.is_ascii_digit())
                        })
                    })
                })
        {
            return Ok(());
        }
        if self.source.git && source.starts_with(home.join("git/checkouts")) {
            return Ok(());
        }
        Err(Errno::OPNOTSUPP.into())
    }
}

fn fingerprint_json(folder: &OwnedFd) -> io::Result<(String, Value)> {
    let names = files::directories(folder)?;
    let mut json = names.iter().filter_map(|name| name.strip_suffix(".json"));
    let name = json.next().ok_or(Errno::INVAL)?;
    if json.next().is_some() {
        return Err(Errno::INVAL.into());
    }
    let value = serde_json::from_slice(&files::read(folder, &format!("{name}.json"), METADATA)?)?;
    Ok((name.to_owned(), value))
}

pub(super) fn short_hash(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl Unit<'_> {
    pub fn script_dependencies(&self) -> Option<&[u64]> {
        match &self.kind {
            Kind::RunScript(ids) => Some(ids),
            _ => None,
        }
    }

    pub fn build_script(&self) -> Option<u64> {
        match self.kind {
            Kind::BuildScript(id) => Some(id),
            _ => None,
        }
    }

    pub fn stage(
        &self,
        parent: &OwnedFd,
        budget: &mut Budget,
    ) -> io::Result<(tempfile::TempDir, Placed)> {
        let temp = files::staging(parent)?;
        let name = temp.path().file_name().ok_or(Errno::INVAL)?;
        let dest = open_at(parent, Path::new(name), DIRECTORY)?;
        let mut placed = Placed::default();
        self.place_records(&dest, budget, &mut placed)?;
        Ok((temp, placed))
    }

    fn place_records(
        &self,
        dest: &OwnedFd,
        budget: &mut Budget,
        placed: &mut Placed,
    ) -> io::Result<()> {
        for name in files::directories(&self.root)? {
            if !matches!(name.as_str(), "out" | "run" | "fingerprint") {
                return Err(Errno::OPNOTSUPP.into());
            }
        }
        self.copy_dir(dest, "out", budget, placed)?;
        if self.script_dependencies().is_some() {
            self.copy_dir(dest, "run", budget, placed)?;
        }
        self.copy_dir(dest, "fingerprint", budget, placed)
    }

    fn copy_dir(
        &self,
        dest: &OwnedFd,
        name: &str,
        budget: &mut Budget,
        placed: &mut Placed,
    ) -> io::Result<()> {
        let src = open_at(&self.root, Path::new(name), DIRECTORY)?;
        let dst = files::child_dir(dest, name)?;
        self.copy(&src, &dst, name, 0, budget, placed)
    }

    fn copy(
        &self,
        src: &OwnedFd,
        dst: &OwnedFd,
        section: &str,
        depth: usize,
        budget: &mut Budget,
        placed: &mut Placed,
    ) -> io::Result<()> {
        for name in files::directories(src)? {
            budget.check()?;
            let stat = fs::statat(src, &name, AtFlags::SYMLINK_NOFOLLOW)?;
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory
                    if section == "out" && self.script_dependencies().is_some() && depth < 8 =>
                {
                    let old = open_at(src, Path::new(&name), DIRECTORY)?;
                    let new = files::child_dir(dst, &name)?;
                    self.copy(&old, &new, section, depth + 1, budget, placed)?;
                }
                FileType::RegularFile => {
                    self.copy_file(src, dst, section, &name, budget, placed)?
                }
                _ => return Err(Errno::OPNOTSUPP.into()),
            }
        }
        Ok(())
    }

    fn copy_file(
        &self,
        src: &OwnedFd,
        dst: &OwnedFd,
        section: &str,
        name: &str,
        budget: &mut Budget,
        placed: &mut Placed,
    ) -> io::Result<()> {
        let os_name = OsStr::new(name);
        let (file, stat) = files::regular(src, os_name)?;
        let can_link = section == "out"
            && self.package.matches.link_archives
            && matches!(&self.kind, Kind::Library(archive) if name == archive);
        let mut archive = [0; 8];
        if can_link
            && file.read_exact_at(&mut archive, 0).is_ok()
            && &archive == b"!<arch>\n"
            && files::link(src, dst, os_name, &stat)?
        {
            placed.linked += 1;
            return Ok(());
        }
        if let Some(bytes) = self.translated(src, section, name)? {
            files::write(
                dst,
                os_name,
                bytes.as_slice(),
                bytes.len() as u64,
                &stat,
                budget,
            )?;
        } else {
            files::write(dst, os_name, file, stat.st_size as u64, &stat, budget)?;
        }
        placed.copied += 1;
        Ok(())
    }
}
