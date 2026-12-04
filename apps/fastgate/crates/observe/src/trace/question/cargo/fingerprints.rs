//! Keeps proof of exact old fingerprints replaced by the verified Cargo runtime.

pub(super) mod descriptors;
mod events;
mod state;

use super::{Actor, Program};
use crate::cargo::FingerprintKind;
use crate::{CargoArtifactVersion, CargoFingerprintIdentity, CargoFingerprintRewrite, Question};
use descriptors::{Descriptors, Kind, Open};
pub(super) use state::Interval;
use state::{Call, Event, Fingerprint};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(in crate::trace::question) use events::{descriptor, path, rename};

pub(super) struct Fingerprints {
    roots: Vec<PathBuf>,
    files: BTreeMap<PathBuf, Fingerprint>,
    produced: BTreeMap<PathBuf, Output>,
    moved_sources: BTreeMap<PathBuf, PathBuf>,
    descriptors: Descriptors,
}

#[derive(Clone, Copy)]
struct Output {
    open: Call,
    written: Option<u64>,
}

impl Fingerprints {
    pub fn new(
        roots: Vec<PathBuf>,
        before: BTreeMap<PathBuf, CargoFingerprintIdentity>,
    ) -> Option<Self> {
        let files: BTreeMap<_, _> = before
            .into_iter()
            .filter_map(|(path, identity)| {
                inside(&roots, &path)?;
                let kind = FingerprintKind::of(&path);
                Some((path, Fingerprint::new(identity, kind)))
            })
            .collect();
        (!files.is_empty()).then(|| Self {
            roots,
            files,
            produced: BTreeMap::new(),
            moved_sources: BTreeMap::new(),
            descriptors: Descriptors::default(),
        })
    }

    pub fn born(&mut self, parent: u32, child: u32, shared: bool) {
        self.descriptors.born(parent, child, shared);
    }

    pub fn leave(&mut self, pid: u32) {
        self.descriptors.leave(pid);
    }

    fn refuse(&mut self, path: &Path) {
        self.produced.remove(path);
        if let Some(file) = self.files.get_mut(path) {
            file.refuse();
        }
        if let Some(destination) = self.moved_sources.get(path)
            && let Some(file) = self.files.get_mut(destination)
        {
            file.refuse();
        }
    }

    fn replace_fd(&mut self, pid: u32, fd: i32, time: Interval) {
        if let Some(path) = self.descriptors.replace(pid, fd, time) {
            self.refuse(&path);
        }
    }

    fn clear_range(&mut self, pid: u32, min: u32, max: u32) {
        for path in self.descriptors.clear_range(pid, min, max) {
            self.refuse(&path);
        }
    }

    fn open(
        &mut self,
        question: &Question,
        spelled: &Path,
        path: PathBuf,
        fd: i32,
        actor: Option<Actor>,
        time: Interval,
    ) {
        if self.moved_sources.contains_key(&path) {
            self.refuse(&path);
            return;
        }
        let call = (time.end, question.pid);
        let candidate = self.files.get(&path);
        let known = candidate.is_some() || self.produced.contains_key(&path);
        let Some(actor) = actor.filter(|actor| actor.program == Program::Cargo && spelled == path)
        else {
            if known {
                self.refuse(&path);
            }
            return;
        };
        let Some(kind) = open_kind(question, candidate) else {
            if known {
                self.refuse(&path);
            }
            return;
        };
        if !self.opened(&path, call, kind, time) {
            return;
        }
        self.descriptors.install(
            fd,
            Open {
                path,
                actor,
                kind,
                call,
                end: time.end,
            },
        );
    }

    fn opened(&mut self, path: &Path, call: Call, kind: Kind, time: Interval) -> bool {
        if let Some(file) = self.files.get_mut(path) {
            let event = if kind == Kind::Read {
                Event::Read(call)
            } else {
                Event::Truncate(call)
            };
            file.step(event, time);
        } else if kind == Kind::Create && inside(&self.roots, path).is_some() {
            self.produced.insert(
                path.to_owned(),
                Output {
                    open: call,
                    written: None,
                },
            );
        } else {
            self.refuse(path);
            return false;
        }
        true
    }

    fn use_fd(
        &mut self,
        pid: u32,
        fd: i32,
        named: Option<&Path>,
        actor: Option<Actor>,
        action: Io,
        time: Interval,
    ) {
        let open = self.descriptors.get(pid, fd).map(|opened| {
            let last = opened.end;
            opened.end = opened.end.max(time.end);
            (opened.clone(), last)
        });
        let valid = open.as_ref().filter(|(open, last)| {
            named == Some(open.path.as_path())
                && actor == Some(open.actor)
                && pid == open.call.1
                && *last < time.start
        });
        if let Some((open, _)) = valid {
            match (action, open.kind) {
                (Io::Timestamp, Kind::Read | Kind::Truncate) => {
                    if let Some(file) = self.files.get_mut(&open.path) {
                        file.step(
                            Event::Timestamp {
                                read: open.call,
                                call: (time.end, pid),
                            },
                            time,
                        );
                    }
                    return;
                }
                (Io::PathInspect, Kind::Read | Kind::Truncate) => {
                    if let Some(file) = self.files.get_mut(&open.path) {
                        file.metadata((time.end, pid), true, time);
                    }
                    return;
                }
                (Io::Inspect, _) if self.inspect_marker(&open.path, actor, true, time) => return,
                (Io::Read | Io::Inspect, Kind::Read) => {
                    if let Some(file) = self.files.get_mut(&open.path) {
                        file.step(Event::Consume(open.call), time);
                    }
                    return;
                }
                (Io::Write, Kind::Truncate) => {
                    if let Some(file) = self.files.get_mut(&open.path) {
                        file.step(Event::PositiveWrite(open.call), time);
                    }
                    return;
                }
                (Io::Write, Kind::Create) => {
                    if let Some(source) = self
                        .produced
                        .get_mut(&open.path)
                        .filter(|file| file.open == open.call)
                    {
                        source.written = Some(time.end);
                        return;
                    }
                }
                _ => {}
            }
        }
        if let Some((open, _)) = open {
            self.refuse(&open.path);
        }
        if let Some(path) = named {
            self.refuse(path);
        }
    }

    fn inspect_marker(
        &mut self,
        path: &Path,
        actor: Option<Actor>,
        ok: bool,
        time: Interval,
    ) -> bool {
        let Some(file) = self
            .files
            .get_mut(path)
            .filter(|file| file.is_invoked_timestamp())
        else {
            return false;
        };
        if ok && actor.is_some_and(|actor| actor.program == Program::Cargo) {
            file.step(Event::Inspect, time);
        } else {
            file.refuse();
        }
        true
    }

    pub fn finish(mut self, trusted: Option<&Path>) -> Vec<CargoFingerprintRewrite> {
        std::mem::take(&mut self.files)
            .into_iter()
            .filter_map(|(path, proof)| {
                if !proof.replacement_ready() {
                    return None;
                }
                let root = inside(&self.roots, &path)?;
                let after = CargoArtifactVersion::read(root, &path).ok()?;
                let trusted = trusted == Some(root);
                proof.finish(path, after, trusted)
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Io {
    Read,
    Write,
    Timestamp,
    Inspect,
    PathInspect,
    Ambiguous,
}

fn inside<'a>(roots: &'a [PathBuf], path: &Path) -> Option<&'a Path> {
    if !super::super::plain(path) {
        return None;
    }
    roots
        .iter()
        .filter(|root| path != *root && path.starts_with(root))
        .max_by_key(|root| root.as_os_str().len())
        .map(PathBuf::as_path)
}

fn open_kind(question: &Question, file: Option<&Fingerprint>) -> Option<Kind> {
    let candidate = file.is_some();
    if !question.flag("O_CLOEXEC")
        || question.flag("O_PATH")
        || question.flag("O_APPEND")
        || question.flag("O_TMPFILE")
        || question.flag("O_DIRECTORY")
    {
        return None;
    }
    let writable = question.flag("O_WRONLY") || question.flag("O_RDWR");
    if file.is_some_and(Fingerprint::awaits_recreate) {
        (writable && question.flag("O_CREAT") && question.flag("O_TRUNC")).then_some(Kind::Truncate)
    } else if candidate && writable && question.flag("O_TRUNC") && !question.flag("O_EXCL") {
        let marker = file.is_some_and(Fingerprint::is_invoked_timestamp);
        (!marker || question.flag("O_WRONLY") && question.flag("O_CREAT")).then_some(Kind::Truncate)
    } else if candidate
        && question.flag("O_RDONLY")
        && !question.flag("O_CREAT")
        && !question.flag("O_TRUNC")
    {
        Some(Kind::Read)
    } else if !candidate && writable && question.flag("O_CREAT") && question.flag("O_EXCL") {
        Some(Kind::Create)
    } else {
        None
    }
}
