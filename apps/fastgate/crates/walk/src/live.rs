//! The live tree as the walk reads it: `/` and every mount a lookup reaches, each pinned as its own
//! root, so a path is resolved from `/` the way the kernel resolves it and each object is answered
//! on its own mount.
//!
//! Each root a lookup walks through is entered, `/` included. A lookup that reaches another mount's
//! root continues below it, under that mount pinned at its path, and one that leaves a root by `..` or an absolute link target starts again at `/` with
//! the links it has followed counted, so the kernel's limit holds across mounts. Procfs and sysfs
//! objects have no ordinary stamps. The walker handles permitted host pseudo-files separately.

mod errno;
mod trail;

pub(crate) use errno::{is_lookup, name as errno_name};
pub(crate) use trail::{Ending, Spot, Step, Trail};

use crate::Refusal;
use fastgate_answer::{End, GuardedRead, LastLink, Lease, Listing, Refused, Root as Pinned, Stamp};
use fastgate_tree::{AccessAnswers, Ask};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most roots one lookup passes through. Each leg either ends the lookup or follows a link or
/// enters a mount, and the kernel allows 40 links, so a lookup past this is refused.
const MAX_LEGS: usize = 256;

/// The longest the walk waits for the clock to pass a folder's ctime before it lists the folder.
/// A ctime kept to the microsecond only settles two seconds after it.
const SETTLE_LIMIT: Duration = Duration::from_secs(3);

pub(crate) struct Live {
    /// `/` first, then each mount in the order a lookup first reached it.
    anchors: Vec<Pinned>,
}

/// Where a lookup goes on from: below this anchor, these names, after this many links.
struct Leg {
    anchor: usize,
    rest: PathBuf,
    hops: u32,
}

/// The mount one leg of a lookup ran below.
struct Base {
    path: PathBuf,
    anchor: usize,
}

impl Base {
    fn spot(&self, label: &Path) -> Spot {
        Spot {
            path: join(&self.path, label),
            anchor: self.anchor,
        }
    }

    fn step(&self, step: fastgate_answer::Step) -> Step {
        match step {
            fastgate_answer::Step::Enter { label, stamp } => Step::Enter {
                spot: self.spot(&label),
                stamp,
            },
            fastgate_answer::Step::Link {
                label,
                stamp,
                target,
            } => Step::Link {
                spot: self.spot(&label),
                stamp,
                target,
            },
        }
    }
}

enum Next {
    Leg(Leg),
    End(Ending),
}

impl Live {
    pub fn new() -> Result<Self, Refusal> {
        let host = Pinned::pin(Path::new("/")).map_err(|why| refused(PathBuf::from("/"), why))?;
        Ok(Self {
            anchors: vec![host],
        })
    }

    /// Why answers on mount `anchor` belong in the operational lane, if they do.
    pub fn reason(&self, anchor: usize) -> Option<&str> {
        self.anchors[anchor].file_system().operational_reason()
    }

    /// Looks up `path`, an absolute spelling that may hold links, `.` and `..`, from `/`.
    pub fn resolve(&mut self, path: &Path, last: LastLink) -> Result<Trail, Refusal> {
        if !path.is_absolute() {
            return Err(refused(path.to_owned(), Refused::NotALabel));
        }
        self.lookup(path, last)
    }

    /// Pre-read a file route and keep it only if it stayed on the pinned root without links.
    pub fn resolve_plain(&self, path: &Path, last: LastLink) -> Option<Trail> {
        use fastgate_answer::{Kind, Step as AnswerStep};
        let root = &self.anchors[0];
        let version = root.resolve_mount_after(&below_slash(path), last, 0);
        let End::Found { label, stamp } = version.end else {
            return None;
        };
        if stamp.kind() != Kind::File
            || version
                .steps
                .iter()
                .any(|step| matches!(step, AnswerStep::Link { .. }))
        {
            return None;
        }
        let base = Base {
            path: root.path().to_owned(),
            anchor: 0,
        };
        let spot = base.spot(&label);
        if spot.path != path {
            return None;
        }
        let mut steps = Vec::with_capacity(version.steps.len() + 1);
        steps.push(Step::Enter {
            spot: base.spot(Path::new("")),
            stamp: *root.stamp(),
        });
        steps.extend(version.steps.into_iter().map(|step| base.step(step)));
        Some(Trail {
            steps,
            end: Ending::Found { spot, stamp },
        })
    }

    /// Gets the stamp of an exact named directory without following aliases.
    pub fn pinned_directory(&mut self, path: &Path) -> Result<Option<Stamp>, Refusal> {
        let trail = self.resolve(path, LastLink::Stop)?;
        match trail.end {
            Ending::Found { spot, stamp }
                if spot.path == path
                    && stamp.kind() == fastgate_answer::Kind::Directory
                    && !trail
                        .steps
                        .iter()
                        .any(|step| matches!(step, Step::Link { .. })) =>
            {
                Ok(Some(stamp))
            }
            _ => Ok(None),
        }
    }

    fn lookup(&mut self, path: &Path, last: LastLink) -> Result<Trail, Refusal> {
        let mut steps = Vec::new();
        let mut leg = Leg {
            anchor: 0,
            rest: below_slash(path),
            hops: 0,
        };
        for _ in 0..MAX_LEGS {
            let root = &self.anchors[leg.anchor];
            let base = Base {
                path: root.path().to_owned(),
                anchor: leg.anchor,
            };
            if !leg.rest.as_os_str().is_empty() {
                let stamp = *root.stamp();
                steps.push(Step::Enter {
                    spot: base.spot(Path::new("")),
                    stamp,
                });
            }
            let resolution = root.resolve_mount_after(&leg.rest, last, leg.hops);
            steps.extend(resolution.steps.into_iter().map(|step| base.step(step)));
            leg = match self.next(&base, resolution.end)? {
                Next::Leg(leg) => leg,
                Next::End(end) => return Ok(Trail { steps, end }),
            };
        }
        Err(refused(path.to_owned(), Refused::Errno(Errno::LOOP)))
    }

    /// Where a lookup goes after one leg ended with `end` below `base`.
    fn next(&mut self, base: &Base, end: End) -> Result<Next, Refusal> {
        Ok(match end {
            End::Found { label, stamp } => Next::End(Ending::Found {
                spot: base.spot(&label),
                stamp,
            }),
            End::Missing { label, errno } => Next::End(missing(base.spot(&label), errno)?),
            End::Escaped { rest, hops } => Next::Leg(Leg {
                anchor: 0,
                rest: below_slash(&rest),
                hops,
            }),
            End::Crossed { label, rest, hops } => Next::Leg(Leg {
                anchor: self.mount(&base.spot(&label).path)?,
                rest,
                hops,
            }),
            End::Refused { label, why } => return Err(refused(base.spot(&label).path, why)),
        })
    }

    /// The anchor of the mount whose root is at `path`, pinned when a lookup first reaches it.
    fn mount(&mut self, path: &Path) -> Result<usize, Refusal> {
        if let Some(known) = self.anchors.iter().position(|root| root.path() == path) {
            return Ok(known);
        }
        if path.starts_with("/proc") {
            return Err(Refusal::Proc {
                path: path.to_owned(),
            });
        }
        if path.starts_with("/sys") {
            return Err(refused(path.to_owned(), Refused::PseudoFilesystem));
        }
        let root = Pinned::pin(path).map_err(|why| refused(path.to_owned(), why))?;
        if root.file_system().name() == Some("proc") {
            return Err(Refusal::Proc {
                path: path.to_owned(),
            });
        }
        if root.file_system().is_pseudo() {
            return Err(refused(path.to_owned(), Refused::PseudoFilesystem));
        }
        self.anchors.push(root);
        Ok(self.anchors.len() - 1)
    }

    /// The stamp and raw target of the link at a place the walk saw.
    pub fn link(&self, spot: &Spot) -> Result<(Stamp, Vec<u8>), Refusal> {
        let (root, label) = self.below(spot);
        root.link(label)
            .map_err(|why| refused(spot.path.clone(), why))
    }

    pub fn access(&self, spot: &Spot, stamp: &Stamp, ask: Ask) -> Result<AccessAnswers, Refusal> {
        let (root, label) = self.below(spot);
        root.access_queries(label, stamp, ask)
            .map_err(|why| refused(spot.path.clone(), why))
    }

    pub fn filesystem_kind(
        &self,
        spot: &Spot,
        stamp: &Stamp,
    ) -> Result<fastgate_tree::FileSystemKind, Refusal> {
        let (root, label) = self.below(spot);
        root.filesystem_kind(label, stamp)
            .map_err(|why| refused(spot.path.clone(), why))
    }

    pub fn kernel_device(
        &self,
        spot: &Spot,
        stamp: Stamp,
    ) -> Result<Option<fastgate_answer::KernelDevice>, Refusal> {
        let (root, label) = self.below(spot);
        root.kernel_device(label, stamp)
            .map_err(|why| refused(spot.path.clone(), why))
    }

    pub fn controlling_terminal_device(&self, spot: &Spot, stamp: &Stamp) -> Result<bool, Refusal> {
        let (root, label) = self.below(spot);
        root.controlling_terminal_device(label, stamp)
            .map_err(|why| refused(spot.path.clone(), why))
    }

    pub fn inspect<T>(
        &self,
        spot: &Spot,
        stamp: Stamp,
        executable: bool,
        read: impl FnOnce(&std::fs::File) -> T,
    ) -> Result<T, Refusal> {
        let (root, label) = self.below(spot);
        root.inspect(label, stamp, executable, read)
            .map_err(|why| refused(spot.path.clone(), why))
    }

    pub(crate) fn read_from_memo(
        &self,
        spot: &Spot,
        stamp: Stamp,
        memo: &fastgate_answer::Memo,
    ) -> Option<GuardedRead> {
        let (root, label) = self.below(spot);
        root.read_from_memo(label, stamp, false, memo)
    }

    pub fn read(
        &self,
        spot: &Spot,
        executable: bool,
        lease: &dyn Lease,
    ) -> Result<GuardedRead, Refusal> {
        let (root, label) = self.below(spot);
        let read = if executable {
            root.read_exec(label, lease)
        } else {
            root.read(label, lease)
        };
        read.map_err(|why| refused(spot.path.clone(), why))
    }

    /// The listing of the folder at a place the walk saw, once the clock has passed its ctime.
    pub fn list(&self, spot: &Spot) -> Result<Listing, Refusal> {
        let (root, label) = self.below(spot);
        let deadline = Instant::now() + SETTLE_LIMIT;
        loop {
            match root.list(label) {
                Err(Refused::Unsettled) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(Refused::Changed) => {
                    let path = spot.path.clone();
                    return Err(Refusal::Moved { path });
                }
                listed => return listed.map_err(|why| refused(spot.path.clone(), why)),
            }
        }
    }

    fn below<'s>(&self, spot: &'s Spot) -> (&Pinned, &'s Path) {
        let root = &self.anchors[spot.anchor];
        let label = spot
            .path
            .strip_prefix(root.path())
            .expect("a place lies below the mount that answered it");
        (root, label)
    }
}

/// A lookup that failed. A `.` or `..` that failed names the folder before it, which could not be
/// searched; no label names that answer, so the folder has none.
fn missing(spot: Spot, errno: Errno) -> Result<Ending, Refusal> {
    let bytes = spot.path.as_os_str().as_bytes();
    let name = bytes.rsplit(|b| *b == b'/').next().unwrap_or_default();
    if matches!(name, b"." | b"..") {
        let folder = &bytes[..bytes.len() - name.len()];
        let path = PathBuf::from(OsStr::from_bytes(folder));
        return Err(refused(path, Refused::Errno(errno)));
    }
    Ok(Ending::Missing { spot, errno })
}

fn refused(path: PathBuf, why: Refused) -> Refusal {
    match why {
        Refused::Forbidden => Refusal::Forbidden { path },
        why => Refusal::NoAnswer { path, why },
    }
}

/// The names of an absolute spelling below `/`, its trailing slash kept.
fn below_slash(path: &Path) -> PathBuf {
    let bytes = path.as_os_str().as_bytes();
    let start = bytes.iter().position(|b| *b != b'/').unwrap_or(bytes.len());
    PathBuf::from(OsStr::from_bytes(&bytes[start..]))
}

fn join(base: &Path, label: &Path) -> PathBuf {
    if label.as_os_str().is_empty() {
        base.to_owned()
    } else {
        base.join(label)
    }
}
