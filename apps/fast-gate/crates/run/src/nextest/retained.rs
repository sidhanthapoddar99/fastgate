//! Builds once, lists cases against one retained build, and reuses it for payload execution.

use super::{NextestRunner, Pass, args, fault, list, prepare, script, sh};
use crate::{
    contract::{Capabilities, Executed, Filter, ResultSink, RunCtx, Runner},
    folder::Producer,
    session::Phase,
};
use fast_gate_config::{Nextest, RunKind};
use fast_gate_observe::ReadOnlyRoot;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

const CARGO_JSON: &str = "retained-cargo.json";
const BINARIES_JSON: &str = "retained-binaries.json";

/// The output of the one guarded build. A source provider must now retain its artifact tree.
pub struct BuiltNextest<'a> {
    ctx: &'a RunCtx<'a>,
    project: Option<String>,
    metadata: BinaryList,
    cargo: MetadataFile,
    binaries: MetadataFile,
}

/// The post-list key inputs and the exact build nextest will use on a miss.
pub struct RetainedNextest<'a> {
    built: BuiltNextest<'a>,
    root: ReadOnlyRoot,
    pub(super) listed: list::Listed,
    identities: BTreeMap<String, [u8; 32]>,
}

impl<'a> BuiltNextest<'a> {
    pub fn build(ctx: &'a RunCtx<'a>) -> fast_gate_diag::Result<Self> {
        let settings = settings(ctx)?;
        if super::docs::enabled(settings, None) {
            return Err(fault::cannot(
                "retained nextest cannot certify the automatic doctest pass",
            ));
        }
        let project = super::check::for_run(ctx.root, &settings.build.manifest, ctx.run)?;
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let files =
            script::Files::in_folder(&producer.folder).map_err(|why| fault::cannot(&why))?;
        let pass = Pass {
            ctx,
            project,
            retained: None,
        };
        let configs = prepare(&pass, &files, &[], "retained-build-")?;
        let mut binaries = args::list_command(settings, &configs);
        binaries.extend(["--list-type".into(), "binaries-only".into()]);
        let text = script::metadata_script(
            &cargo_metadata(settings),
            &producer.folder.path().join(CARGO_JSON),
            &ctx.cargo_command(binaries),
            &producer.folder.path().join(BINARIES_JSON),
        );
        metadata_step(ctx, &files, &text)?;
        let cargo = output(ctx, &producer, CARGO_JSON)?;
        let binaries = output(ctx, &producer, BINARIES_JSON)?;
        let metadata = serde_json::from_slice(&binaries)
            .map_err(|_| fault::no_report(ctx, "invalid retained binary metadata"))?;
        Ok(Self {
            ctx,
            project: pass.project,
            metadata,
            cargo: MetadataFile::new(&cargo).map_err(io_fault)?,
            binaries: MetadataFile::new(&binaries).map_err(io_fault)?,
        })
    }

    pub fn target_directory(&self) -> &Path {
        &self.metadata.build.target
    }

    /// The caller holds the provider's artifact pin from before discovery through retirement.
    pub fn list(self, root: ReadOnlyRoot) -> fast_gate_diag::Result<RetainedNextest<'a>> {
        root.recheck().map_err(io_fault)?;
        let mut identities = self.metadata.identities(&root).map_err(io_fault)?;
        identities.insert("nextest Cargo metadata".into(), self.cargo.hash);
        identities.insert("nextest binary metadata".into(), self.binaries.hash);
        let listed = self.list_retained(&root)?;
        let cases = self
            .metadata
            .verify_cases(&root, &listed)
            .map_err(io_fault)?;
        identities.insert("nextest selected cases".into(), cases);
        root.recheck().map_err(io_fault)?;
        Ok(RetainedNextest {
            built: self,
            root,
            listed,
            identities,
        })
    }

    fn list_retained(&self, root: &ReadOnlyRoot) -> fast_gate_diag::Result<list::Listed> {
        let ctx = self.ctx;
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let files =
            script::Files::in_folder(&producer.folder).map_err(|why| fault::cannot(&why))?;
        let pass = Pass {
            ctx,
            project: self.project.clone(),
            retained: None,
        };
        let configs = prepare(&pass, &files, &[], "retained-list-")?;
        let list = args::list_with_inputs(settings(ctx)?, &configs, self.reuse_args(root)?);
        metadata_step(ctx, &files, &script::list_script(&files, &list))?;
        list::read(ctx, &files)
            .map_err(|why| fault::no_report(ctx, &why))?
            .ok_or_else(|| fault::no_report(ctx, "the retained list produced no inventory"))
    }

    fn reuse_args(&self, root: &ReadOnlyRoot) -> fast_gate_diag::Result<Vec<String>> {
        let target = root
            .path()
            .to_str()
            .ok_or_else(|| fault::cannot("non-UTF-8 artifact root"))?;
        Ok(vec![
            "--cargo-metadata".into(),
            self.cargo.proc_path(),
            "--binaries-metadata".into(),
            self.binaries.proc_path(),
            "--target-dir-remap".into(),
            target.into(),
        ])
    }
}

impl RetainedNextest<'_> {
    pub fn selected(&self) -> &[crate::CaseId] {
        &self.listed.selected
    }

    pub fn recheck(&self) -> fast_gate_diag::Result<()> {
        self.root.recheck().map_err(io_fault)
    }

    /// The lookup uses the retained bytes and listed cases under the same artifact pin.
    pub fn with_cache_inputs<T>(
        &self,
        lookup: impl FnOnce(&BTreeMap<String, [u8; 32]>, &[crate::CaseId]) -> T,
    ) -> fast_gate_diag::Result<T> {
        self.recheck()?;
        let result = lookup(&self.identities, self.selected());
        self.recheck()?;
        Ok(result)
    }

    pub(super) fn reuse_args(&self) -> fast_gate_diag::Result<Vec<String>> {
        self.recheck()?;
        self.built.reuse_args(&self.root)
    }
}

impl Runner for RetainedNextest<'_> {
    fn capabilities(&self) -> Capabilities {
        runner(self.built.ctx).capabilities()
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        if filter.is_some() || !std::ptr::eq(ctx, self.built.ctx) {
            return Executed::stopped(*fault::cannot(
                "the retained build belongs to another full run",
            ));
        }
        let pass = Pass {
            ctx,
            project: self.built.project.clone(),
            retained: Some(self),
        };
        let mut executed = runner(ctx).judged(&pass, None, phase, sink);
        if let Err(why) = self.root.recheck() {
            executed.faults.push(*io_fault(why));
        }
        executed
    }
}

fn runner<'a>(ctx: &'a RunCtx<'a>) -> NextestRunner<'a> {
    NextestRunner::of(&ctx.run.kind).expect("retained build checked the runner")
}

fn settings<'a>(ctx: &'a RunCtx<'a>) -> fast_gate_diag::Result<&'a Nextest> {
    match &ctx.run.kind {
        RunKind::Nextest(settings) => Ok(settings),
        _ => Err(fault::cannot("the retained build needs a nextest target")),
    }
}

fn metadata_step(
    ctx: &RunCtx<'_>,
    files: &script::Files<'_>,
    text: &str,
) -> fast_gate_diag::Result<()> {
    fault::write(files, &files.list_script, text)?;
    let ended = ctx
        .launcher
        .run(&sh(&files.list_script), &[], ctx.target_cap(), &mut |_| {
            true
        });
    let finished = ctx.launcher.finish();
    let ended = ended?;
    if let Some(fault) = finished.faults.into_iter().next() {
        return Err(Box::new(fault));
    }
    if finished.retire != crate::process::Retire::Clean {
        return Err(fault::cannot(
            "the retained nextest preparation did not retire cleanly",
        ));
    }
    if ended.exit != Some(0) || ended.killed {
        return Err(fault::failed(
            ctx,
            "the retained nextest preparation failed",
            ended.exit,
        ));
    }
    Ok(())
}

fn cargo_metadata(settings: &Nextest) -> Vec<String> {
    let mut args = vec![
        "cargo".into(),
        "metadata".into(),
        "--locked".into(),
        "--format-version".into(),
        "1".into(),
        "--manifest-path".into(),
        settings.build.manifest.clone(),
    ];
    if !settings.build.features.is_empty() {
        args.extend(["--features".into(), settings.build.features.join(",")]);
    }
    args
}

fn output(
    ctx: &RunCtx<'_>,
    producer: &Producer<'_>,
    name: &str,
) -> fast_gate_diag::Result<Vec<u8>> {
    producer
        .folder
        .read(name)
        .map_err(|why| fault::no_report(ctx, &why))?
        .filter(|bytes| !bytes.is_empty())
        .ok_or_else(|| fault::no_report(ctx, "the retained build produced no metadata"))
}

fn io_fault(why: io::Error) -> Box<fast_gate_diag::Diagnostic> {
    fault::cannot(&format!(
        "the retained nextest artifacts could not be verified: {why}"
    ))
}

struct MetadataFile {
    file: File,
    hash: [u8; 32],
}

impl MetadataFile {
    fn new(bytes: &[u8]) -> io::Result<Self> {
        let mut file = File::from(memfd_create(
            c"nextest-metadata",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        file.write_all(bytes)?;
        fcntl_add_seals(
            &file,
            SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
        )?;
        Ok(Self {
            file,
            hash: Sha256::digest(bytes).into(),
        })
    }

    fn proc_path(&self) -> String {
        format!("/proc/{}/fd/{}", std::process::id(), self.file.as_raw_fd())
    }
}

#[derive(Deserialize)]
struct BinaryList {
    #[serde(rename = "rust-build-meta")]
    build: BuildMeta,
    #[serde(rename = "rust-binaries")]
    binaries: list::Unique<Binary>,
}

#[derive(Deserialize)]
struct BuildMeta {
    #[serde(rename = "target-directory")]
    target: PathBuf,
}

#[derive(Deserialize)]
struct Binary {
    #[serde(rename = "binary-id")]
    id: String,
    #[serde(rename = "binary-path")]
    path: PathBuf,
}

impl BinaryList {
    fn identities(&self, root: &ReadOnlyRoot) -> io::Result<BTreeMap<String, [u8; 32]>> {
        if !self.build.target.is_absolute() || self.binaries.0.is_empty() {
            return Err(io::Error::other("missing retained build artifacts"));
        }
        self.binaries
            .0
            .iter()
            .map(|(id, binary)| {
                if id.is_empty() || id != &binary.id {
                    return Err(io::Error::other("inconsistent retained binary identity"));
                }
                let relative = binary
                    .path
                    .strip_prefix(&self.build.target)
                    .map_err(io::Error::other)?;
                let mut file = root.executable(relative)?;
                let mut hash = Sha256::new();
                let metadata = file.metadata()?;
                hash.update(metadata.mode().to_le_bytes());
                hash.update(metadata.uid().to_le_bytes());
                hash.update(metadata.gid().to_le_bytes());
                let path = relative.as_os_str().as_encoded_bytes();
                hash.update(path.len().to_le_bytes());
                hash.update(path);
                let mut buf = [0; 8192];
                loop {
                    let len = file.read(&mut buf)?;
                    if len == 0 {
                        break;
                    }
                    hash.update(&buf[..len]);
                }
                Ok((format!("nextest binary {id}"), hash.finalize().into()))
            })
            .collect()
    }

    fn verify_cases(&self, root: &ReadOnlyRoot, listed: &list::Listed) -> io::Result<[u8; 32]> {
        if listed.selected.is_empty() {
            return Err(io::Error::other(
                "the retained build lists no selected cases",
            ));
        }
        for (id, path) in &listed.binary_paths {
            let expected = self
                .binaries
                .0
                .get(id)
                .and_then(|binary| binary.path.strip_prefix(&self.build.target).ok())
                .map(|relative| root.path().join(relative));
            if expected.is_none() || expected.as_ref() != path.as_ref() {
                return Err(io::Error::other(
                    "the list named an executable outside the retained build",
                ));
            }
        }
        let mut hash = Sha256::new();
        for case in &listed.selected {
            if !case
                .group()
                .is_some_and(|id| self.binaries.0.contains_key(id))
            {
                return Err(io::Error::other("the list names an unretained test binary"));
            }
            let name = case.0.as_bytes();
            hash.update(name.len().to_le_bytes());
            hash.update(name);
        }
        Ok(hash.finalize().into())
    }
}

#[cfg(test)]
mod tests;
