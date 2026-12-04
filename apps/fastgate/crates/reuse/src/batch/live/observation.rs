//! A live answer and the stamp or lookup result that pass B must repeat.

mod access;
mod devices;
mod revision;

use access::AccessProof;
use devices::{access_queries, character_device, special, terminal_device, verify_device};
use fastgate_answer::{
    Coarse, DirectoryAnchor, HostPseudo, Kind, LeaseAncestor, Memo, NoLease, Refused, Root,
    SharedTemp, Stamp, host_pseudo, shared_temp_traversal,
};
use fastgate_tree::{
    AccessAnswers, Answer, Ask, Digest, FileSystemKind, Kind as TreeKind, Listing, Meta, Name,
    Object,
};
use rustix::io::Errno;
use std::fmt;
use std::path::Path;

pub(super) type Stat = Result<Stamp, Refused>;

#[derive(Clone, Copy, Debug)]
pub(in crate::batch) enum Failure {
    Root,
    Moved,
    Refused(Refused),
    BadListing,
    MissingDetail,
    UnsupportedRead,
    TerminalDevice,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root => f.write_str("the root could not be pinned or is a different checkout"),
            Self::Moved => f.write_str("the object changed between the two passes"),
            Self::Refused(why) => why.fmt(f),
            Self::BadListing => f.write_str("the listing has an invalid name or unknown kind"),
            Self::MissingDetail => f.write_str("the collected answer lacks a requested field"),
            Self::UnsupportedRead => f.write_str(
                "the read target is neither a regular file nor a supported kernel device",
            ),
            Self::TerminalDevice => {
                f.write_str("the open target is no longer a direct controlling-terminal device")
            }
        }
    }
}

impl From<Refused> for Failure {
    fn from(why: Refused) -> Self {
        Self::Refused(why)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    Present(Stamp),
    StableDirectory(Stamp),
    Absent,
    Denied(Errno),
    HostPseudo(HostPseudo),
    SharedTemp(SharedTemp),
    LeaseAncestor(LeaseAncestor),
}

impl Presence {
    fn collect(stat: Stat, ask: Ask) -> Result<Self, Failure> {
        match stat {
            Ok(stamp) if ask.stable_directory_only() && stamp.kind() == Kind::Directory => {
                Ok(Self::StableDirectory(stamp))
            }
            Ok(stamp) => Ok(Self::Present(stamp)),
            Err(Refused::Errno(Errno::NOENT)) => Ok(Self::Absent),
            Err(Refused::Errno(errno @ (Errno::ACCESS | Errno::NOTDIR | Errno::NAMETOOLONG))) => {
                Ok(Self::Denied(errno))
            }
            Err(why) => Err(why.into()),
        }
    }

    fn agrees(self, next: Self, ask: Ask) -> bool {
        match (self, next) {
            (Self::StableDirectory(before), Self::StableDirectory(after)) => {
                before.same_stable_directory(&after)
            }
            (Self::Present(before), Self::Present(after)) if character_device(ask, &before) => {
                before.same_character_device(&after)
            }
            _ => self == next,
        }
    }
}

#[derive(Debug)]
pub(in crate::batch) struct Observation {
    presence: Presence,
    mount_strict: bool,
    revision: Option<Digest>,
    details: Details,
}

#[derive(Debug, Default)]
struct Details {
    traversal: Option<Box<Observation>>,
    anchor: Option<DirectoryAnchor>,
    file: Option<Result<FileData, Failure>>,
    exec: Option<Result<u16, Failure>>,
    link: Option<Vec<u8>>,
    listing: Option<Result<Listing, Failure>>,
    device: Option<Result<(), Failure>>,
    access: AccessProof,
    access_queries: AccessAnswers,
    filesystem_kind: Option<FileSystemKind>,
    controlling_terminal_device: bool,
}

#[derive(Debug)]
struct FileData {
    digest: Digest,
    lease_reason: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub(super) struct ReadContext<'a> {
    pub(super) sampled: Coarse,
    pub(super) memo: &'a Memo,
    pub(super) runtime_revisions: bool,
}

impl Observation {
    #[cfg(test)]
    pub fn read(
        root: &Root,
        path: &Path,
        ask: Ask,
        stat: Stat,
        sampled: Coarse,
    ) -> Result<Self, Failure> {
        Self::read_with_memo(
            root,
            path,
            ask,
            stat,
            ReadContext {
                sampled,
                memo: &Memo::new(),
                runtime_revisions: false,
            },
        )
    }

    pub(super) fn read_with_memo(
        root: &Root,
        path: &Path,
        ask: Ask,
        stat: Stat,
        read: ReadContext<'_>,
    ) -> Result<Self, Failure> {
        let presence = if ask.contains(Ask::LEASE_ANCESTOR_STAT) {
            Presence::LeaseAncestor(lease_ancestor(root, path, ask, stat)?)
        } else if let Some(anchor) = shared_temp_traversal(root.path(), path, ask) {
            Presence::SharedTemp(SharedTemp::read(anchor, Some(stat?))?)
        } else {
            Presence::collect(stat, ask)?
        };
        let mut details = match presence {
            Presence::Present(stamp) => Details::read(root, path, ask, &stamp, read)?,
            _ => Details::default(),
        };
        if ask.contains(Ask::DIRECTORY_ANCHOR) {
            details.anchor = Some(root.directory_anchor(path, &stat?, ask.contains(Ask::ENTER))?);
        }
        if let Presence::Present(stamp) = presence {
            details.access.check(root, path, ask, &stamp);
            details.access_queries = access_queries(root, path, ask, &stamp)?;
        }
        let mount_strict = root.file_system().operational_reason().is_none();
        let revision = read
            .runtime_revisions
            .then(|| revision::read(root, path, ask, stat, read.sampled))
            .flatten();
        Ok(Self {
            presence,
            mount_strict,
            revision,
            details,
        })
    }

    pub fn read_host(path: &Path, ask: Ask) -> Result<Self, Failure> {
        Ok(Self {
            presence: Presence::HostPseudo(host_pseudo(path, ask)?),
            mount_strict: false,
            revision: None,
            details: Details::default(),
        })
    }

    pub fn keep_plain_enter(&mut self, root: &Root, path: &Path, stat: Stat, sampled: Coarse) {
        if matches!(self.presence, Presence::LeaseAncestor(_)) || self.details.anchor.is_some() {
            self.details.traversal = Self::read_with_memo(
                root,
                path,
                Ask::ENTER,
                stat,
                ReadContext {
                    sampled,
                    memo: &Memo::new(),
                    runtime_revisions: false,
                },
            )
            .ok()
            .map(Box::new);
        }
    }

    pub fn confirm_host(&self, path: &Path, ask: Ask) -> Result<(), Failure> {
        self.confirm_host_value(host_pseudo(path, ask)?)
    }

    fn confirm_host_value(&self, found: HostPseudo) -> Result<(), Failure> {
        if self.presence == Presence::HostPseudo(found) {
            Ok(())
        } else {
            Err(Failure::Moved)
        }
    }

    pub fn confirm(
        &mut self,
        root: &Root,
        path: &Path,
        ask: Ask,
        stat: Stat,
    ) -> Result<(), Failure> {
        self.revision = self.revision.filter(|first| {
            revision::read(root, path, ask, stat, Coarse::now()).as_ref() == Some(first)
        });
        if let Some(first) = self.details.anchor
            && root.directory_anchor(path, &stat?, ask.contains(Ask::ENTER))? != first
        {
            return Err(Failure::Moved);
        }
        if let Presence::LeaseAncestor(first) = self.presence {
            if lease_ancestor(root, path, ask, stat)? != first {
                return Err(Failure::Moved);
            }
            self.confirm_plain_enter(root, path, stat);
            return Ok(());
        }
        if ask.is_directory_anchor() {
            self.details.access.check(root, path, ask, &stat?);
            self.confirm_plain_enter(root, path, stat);
            return Ok(());
        }
        if let Presence::SharedTemp(first) = self.presence {
            let anchor = shared_temp_traversal(root.path(), path, ask).ok_or(Failure::Moved)?;
            let current = SharedTemp::read(anchor, Some(stat?))?;
            return if current == first {
                Ok(())
            } else {
                Err(Failure::Moved)
            };
        }
        let current = Presence::collect(stat, ask)?;
        if !self.presence.agrees(current, ask) {
            return Err(Failure::Moved);
        }
        if let Presence::Present(stamp) = current {
            self.details.access.check(root, path, ask, &stamp);
            self.details.check_device(root, path, ask, stamp);
            if self.details.access_queries != access_queries(root, path, ask, &stamp)? {
                return Err(Failure::Moved);
            }
            if ask.contains(Ask::FILESYSTEM_KIND)
                && self.details.filesystem_kind != Some(root.filesystem_kind(path, &stamp)?)
            {
                return Err(Failure::Moved);
            }
            if ask.contains(Ask::CONTROLLING_TERMINAL_DEVICE) {
                terminal_device(root, path, &stamp)?;
            }
        }
        Ok(())
    }

    fn confirm_plain_enter(&mut self, root: &Root, path: &Path, stat: Stat) {
        if self
            .details
            .traversal
            .as_mut()
            .is_some_and(|traversal| traversal.confirm(root, path, Ask::ENTER, stat).is_err())
        {
            self.details.traversal = None;
        }
    }

    pub fn answer(&self, ask: Ask) -> Result<Answer, Failure> {
        if ask == Ask::ENTER && self.details.anchor.is_some() {
            return self
                .details
                .traversal
                .as_ref()
                .ok_or(Failure::MissingDetail)?
                .answer(ask);
        }
        match self.presence {
            Presence::Present(stamp) => self.details.answer(ask, &stamp),
            Presence::StableDirectory(stamp) if ask.stable_directory_only() => {
                self.details.answer(ask, &stamp)
            }
            Presence::StableDirectory(_) => Err(Failure::MissingDetail),
            Presence::Absent => Ok(Answer::Absent),
            Presence::Denied(errno) => {
                Answer::denied(errno.raw_os_error()).map_err(|_| Failure::MissingDetail)
            }
            Presence::HostPseudo(found) => found.answer(ask).map_err(Failure::from),
            Presence::SharedTemp(_) if ask == Ask::ENTER => {
                Ok(Answer::present(Object::new(TreeKind::Directory)))
            }
            Presence::SharedTemp(_) => Err(Failure::MissingDetail),
            Presence::LeaseAncestor(identity) if ask.is_lease_ancestor_stat() => {
                Ok(identity.answer())
            }
            Presence::LeaseAncestor(_) if ask == Ask::ENTER => self
                .details
                .traversal
                .as_ref()
                .ok_or(Failure::MissingDetail)?
                .answer(ask),
            Presence::LeaseAncestor(_) => Err(Failure::MissingDetail),
        }
    }

    /// A revision confirmed by both live observations for a runtime pass.
    pub(in crate::batch) fn revision(&self) -> Option<Digest> {
        self.revision
    }

    /// The entire stamp is available only when confirmation compared it in full. Device and
    /// directory anchors may carry a stamp from the first pass while confirming fewer fields.
    pub fn confirmed_stamp(&self) -> Option<Stamp> {
        match self.presence {
            Presence::Present(stamp)
                if self.details.anchor.is_none() && stamp.kind() != Kind::CharDevice =>
            {
                Some(stamp)
            }
            _ => None,
        }
    }

    pub(in crate::batch) fn file_stamp(&self) -> Option<Stamp> {
        self.confirmed_stamp()
            .filter(|stamp| stamp.kind() == Kind::File)
    }

    pub fn operational_mount(&self) -> bool {
        !self.mount_strict
    }

    pub fn no_lease(&self, ask: Ask) -> bool {
        (ask.contains(Ask::DIRECTORY_ANCHOR) && self.details.anchor.is_some())
            || matches!(self.presence, Presence::SharedTemp(_))
            || matches!(self.presence, Presence::LeaseAncestor(_))
                && (ask.is_lease_ancestor_stat()
                    || self
                        .details
                        .traversal
                        .as_ref()
                        .is_some_and(|obs| obs.no_lease(ask)))
            || ask.stable_directory_only()
            || wants_metadata(ask)
                && matches!(&self.details.file, Some(Ok(file)) if file.lease_reason.is_some())
    }
}

fn lease_ancestor(
    root: &Root,
    path: &Path,
    ask: Ask,
    stat: Stat,
) -> Result<LeaseAncestor, Failure> {
    if !ask.is_lease_ancestor_stat() {
        return Err(Failure::MissingDetail);
    }
    let stamp = stat?;
    if path.as_os_str().is_empty() {
        Ok(LeaseAncestor::read(root.path(), Some(stamp))?)
    } else {
        Ok(LeaseAncestor::read(&root.path().join(path), Some(stamp))?)
    }
}

#[cfg(test)]
mod filesystem_kind_tests;
#[cfg(test)]
mod pseudo_tests;
#[cfg(test)]
mod stable_directory_tests;
#[cfg(test)]
mod terminal_tests;

impl Details {
    fn read(
        root: &Root,
        path: &Path,
        ask: Ask,
        stamp: &Stamp,
        read: ReadContext<'_>,
    ) -> Result<Self, Failure> {
        if !ask.is_directory_anchor()
            && !character_device(ask, stamp)
            && !stamp.settled(read.sampled)
        {
            return Err(Refused::Unsettled.into());
        }
        let mut details = Self::default();
        if ask.contains(Ask::FILESYSTEM_KIND) {
            details.filesystem_kind = Some(root.filesystem_kind(path, stamp)?);
        }
        if ask.contains(Ask::CONTROLLING_TERMINAL_DEVICE) {
            terminal_device(root, path, stamp)?;
            details.controlling_terminal_device = true;
        }
        match stamp.kind() {
            Kind::File if wants_metadata(ask) => {
                details.read_file(root, path, ask, stamp, read.memo)
            }
            Kind::Link => {
                let (seen, bytes) = root.link(path)?;
                same(stamp, &seen)?;
                details.link = Some(bytes);
            }
            Kind::Directory if ask.contains(Ask::LIST) => {
                details.listing = Some(list(root, path, stamp));
            }
            _ => {}
        }
        details.check_device(root, path, ask, *stamp);
        Ok(details)
    }

    fn check_device(&mut self, root: &Root, path: &Path, ask: Ask, stamp: Stamp) {
        if wants_contents(ask) && special(stamp.kind()) {
            let current = verify_device(root, path, ask, stamp);
            self.device = Some(self.device.take().unwrap_or(Ok(())).and(current));
        }
    }

    fn read_file(&mut self, root: &Root, path: &Path, ask: Ask, stamp: &Stamp, memo: &Memo) {
        let exec = ask.contains(Ask::EXEC);
        if let Some(read) = root.read_from_memo(path, *stamp, exec, memo) {
            self.file = Some(Ok(file_data(&read)));
            self.exec = read.exec_bits().map(|bits| Ok(bits as u16));
            return;
        }
        if exec {
            let exec = root
                .read_exec(path, &NoLease)
                .map_err(Failure::from)
                .and_then(|read| {
                    same(stamp, read.stamp())?;
                    Ok(read)
                });
            self.exec = Some(exec.and_then(|read| {
                read.exec_bits()
                    .map(|bits| bits as u16)
                    .ok_or(Failure::MissingDetail)
            }));
            if let Ok(read) = exec {
                self.file = Some(Ok(file_data(&read)));
                return;
            }
        }
        self.file = Some(
            root.read(path, &NoLease)
                .map_err(Failure::from)
                .and_then(|read| {
                    same(stamp, read.stamp())?;
                    Ok(file_data(&read))
                }),
        );
    }

    fn answer(&self, ask: Ask, stamp: &Stamp) -> Result<Answer, Failure> {
        self.access.require(ask, stamp.kind())?;
        let mut object = Object::new(kind(stamp.kind()));
        if ask.contains(Ask::DIRECTORY_ANCHOR) {
            object.anchor = Some(self.anchor.ok_or(Failure::MissingDetail)?.identity);
        }
        for mode in ask.accesses() {
            let result = self
                .access_queries
                .result(mode)
                .ok_or(Failure::MissingDetail)?;
            object.access.set(mode, result);
        }
        if wants_contents(ask) && special(stamp.kind()) {
            needed(&self.device)?;
        }
        if ask.wants_meta() {
            object.meta = Some(Meta {
                mode: stamp.mode() as u16,
                uid: stamp.uid(),
                gid: stamp.gid(),
            });
            if stamp.kind() == Kind::File {
                object.content = Some(needed(&self.file)?.digest);
            }
        }
        if ask.contains(Ask::EXEC) && stamp.kind() == Kind::File {
            object.exec = Some(*needed(&self.exec)?);
        }
        if ask.contains(Ask::LIST) && stamp.kind() == Kind::Directory {
            object.listing = Some(needed(&self.listing)?.clone());
        }
        if ask.contains(Ask::FILESYSTEM_KIND) {
            object.filesystem_kind = Some(self.filesystem_kind.ok_or(Failure::MissingDetail)?);
        }
        if ask.contains(Ask::STABLE_DIRECTORY) {
            object.stable_directory = Some(stamp.stable_directory().ok_or(Failure::MissingDetail)?);
        }
        if character_device(ask, stamp) {
            object.character_device = stamp.rdev();
        }
        if ask.contains(Ask::CONTROLLING_TERMINAL_DEVICE) {
            if !self.controlling_terminal_device {
                return Err(Failure::MissingDetail);
            }
            object.controlling_terminal_device = true;
        }
        object.link.clone_from(&self.link);
        Ok(Answer::present(object))
    }
}

fn file_data(read: &fastgate_answer::GuardedRead) -> FileData {
    FileData {
        digest: Digest(*read.digest()),
        lease_reason: read.lease().operational_reason(),
    }
}

fn needed<T>(field: &Option<Result<T, Failure>>) -> Result<&T, Failure> {
    field
        .as_ref()
        .ok_or(Failure::MissingDetail)?
        .as_ref()
        .map_err(|why| *why)
}

fn same(expected: &Stamp, seen: &Stamp) -> Result<(), Failure> {
    if seen == expected {
        Ok(())
    } else {
        Err(Failure::Moved)
    }
}

fn wants_metadata(ask: Ask) -> bool {
    ask.intersects(Ask::STAT | Ask::READ | Ask::EXEC)
}

fn wants_contents(ask: Ask) -> bool {
    ask.intersects(Ask::READ | Ask::EXEC)
}

fn list(root: &Root, path: &Path, expected: &Stamp) -> Result<Listing, Failure> {
    let current = root.list(path)?;
    same(expected, current.stamp())?;
    let entries = current
        .portable()
        .into_iter()
        .map(|(name, ty)| {
            Ok((
                Name::new(name).map_err(|_| Failure::BadListing)?,
                kind(ty.ok_or(Failure::BadListing)?),
            ))
        })
        .collect::<Result<_, Failure>>()?;
    Listing::new(entries).map_err(|_| Failure::BadListing)
}

fn kind(kind: Kind) -> TreeKind {
    match kind {
        Kind::File => TreeKind::Regular,
        Kind::Directory => TreeKind::Directory,
        Kind::Link => TreeKind::Symlink,
        Kind::Fifo => TreeKind::Fifo,
        Kind::Socket => TreeKind::Socket,
        Kind::CharDevice => TreeKind::CharDevice,
        Kind::BlockDevice => TreeKind::BlockDevice,
    }
}
