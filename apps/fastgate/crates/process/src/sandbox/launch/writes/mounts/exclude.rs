//! Keep the host's fastgate source mount parent outside the sandbox's mount tree.

use super::{bind, mount_path, pinned};
use crate::sandbox::ViewRoot;
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::fs::{self, AtFlags, StatxFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

mod unverified;

#[derive(Serialize, Deserialize)]
pub(super) struct ExcludedMounts {
    mounts: Vec<ExcludedRoot>,
}

#[derive(Serialize, Deserialize)]
struct ExcludedRoot {
    path: PathBuf,
    backing: Option<Backing>,
    own_tmp_exception: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Backing {
    device: Vec<u8>,
    path: PathBuf,
}

#[derive(Serialize, Deserialize)]
pub(super) struct HostTemporary {
    host: Backing,
    granted: Backing,
}

impl HostTemporary {
    fn is_private_bind(&self, backing: &Backing, point: &Path) -> bool {
        point == Path::new("/tmp") && *backing == self.granted
    }

    pub(super) fn identify(grant: impl AsFd) -> io::Result<Self> {
        let host = Path::new("/tmp");
        let fd = pinned(host)?;
        let path = std::fs::read_link(format!("/proc/self/fd/{}", grant.as_fd().as_raw_fd()))?;
        Ok(Self {
            host: Backing::identify(host, fd)?,
            granted: Backing::identify(&path, grant)?,
        })
    }

    pub(super) fn check_mounts(&self, table: &[u8]) -> io::Result<()> {
        self.host.check_mounts(table, |backing, point| {
            if self.is_private_bind(backing, point) {
                return Ok(());
            }
            Err(io::Error::other(format!(
                "mount `{}` covers the host temporary filesystem",
                point.display(),
            )))
        })
    }
}

impl Backing {
    fn identify(path: &Path, fd: impl AsFd) -> io::Result<Self> {
        let mount = fs::statx(fd, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
        if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            return Err(io::Error::other("the excluded mount ID is unavailable"));
        }
        let inventory = std::fs::read("/proc/self/mountinfo")?;
        let id = mount.stx_mnt_id.to_string();
        let fields = inventory
            .split(|byte| *byte == b'\n')
            .find(|line| line.starts_with(id.as_bytes()) && line.get(id.len()) == Some(&b' '))
            .ok_or_else(|| io::Error::other("the excluded mount is missing from mountinfo"))?;
        let columns: Vec<_> = fields.split(|byte| *byte == b' ').collect();
        let [_, _, device, backing, point, ..] = columns.as_slice() else {
            return Err(io::Error::other("the excluded mount row is incomplete"));
        };
        let point = mount_path(point)?;
        let relative = path.strip_prefix(point).map_err(io::Error::other)?;
        Ok(Self {
            device: device.to_vec(),
            path: mount_path(backing)?.join(relative),
        })
    }

    fn check_mounts(
        &self,
        table: &[u8],
        matches: impl Fn(&Backing, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        for line in table
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let fields: Vec<_> = line.split(|byte| *byte == b' ').collect();
            if let [_, _, device, root, point, ..] = fields.as_slice()
                && *device == self.device
            {
                let path = mount_path(root)?;
                if overlaps(&self.path, &path) {
                    matches(
                        &Self {
                            device: device.to_vec(),
                            path,
                        },
                        &mount_path(point)?,
                    )?;
                }
            }
        }
        Ok(())
    }
}

impl ExcludedMounts {
    pub(super) fn identify(output_roots: Option<&[PathBuf; 2]>) -> io::Result<Self> {
        let views = ViewRoot::claim()?;
        let path = views.path().to_owned();
        let mut mounts = vec![ExcludedRoot {
            backing: Some(Backing::identify(&path, views)?),
            path,
            own_tmp_exception: false,
        }];
        if let Some([disk, ram]) = output_roots {
            mounts.push(ExcludedRoot::output(disk, false)?);
            mounts.push(ExcludedRoot::output(ram, true)?);
        }
        Ok(Self { mounts })
    }

    pub(super) fn tools(
        &self,
        argv: &mut Vec<OsString>,
        declared: &[PathBuf],
        local_paths: Vec<PathBuf>,
        hide_tmp: bool,
        scaffold: BTreeSet<PathBuf>,
    ) -> io::Result<Vec<OwnedFd>> {
        let mut view = ToolView {
            local_paths,
            hide_tmp,
            scaffold,
            masked: unverified::mounts(hide_tmp)?,
            ..ToolView::default()
        };
        self.add_siblings(Path::new("/"), argv, &mut view)?;
        view.check_declared(declared)?;
        Ok(view.descriptors)
    }

    fn add_siblings(
        &self,
        parent: &Path,
        argv: &mut Vec<OsString>,
        view: &mut ToolView,
    ) -> io::Result<()> {
        view.split.push(parent.to_path_buf());
        for entry in std::fs::read_dir(parent)? {
            let entry = entry?;
            let path = entry.path();
            if private_entry(&entry.file_name()) || view.masked.contains(&path) {
                continue;
            }
            if self.mounts.iter().any(|root| root.path == path)
                || (view.hide_tmp && path == Path::new("/tmp"))
                || matches!(path.as_os_str().as_encoded_bytes(), b"/dev" | b"/proc")
            {
                continue;
            }
            if self.mounts.iter().any(|root| root.path.starts_with(&path))
                || view.scaffold.iter().any(|dir| dir.starts_with(&path))
                || view.masked.iter().any(|mask| mask.starts_with(&path))
            {
                let ancestor = pinned(&path)?;
                if fs::FileType::from_raw_mode(fs::fstat(&ancestor)?.st_mode)
                    != fs::FileType::Directory
                {
                    return Err(io::Error::other(format!(
                        "the projected directory ancestor `{}` changed type",
                        path.display()
                    )));
                }
                argv.extend(["--dir".into(), path.as_os_str().into()]);
                self.add_siblings(&path, argv, view)?;
                continue;
            }
            // A fixture on /tmp should see its own scratch and project, not
            // several thousand unrelated temporary entries on the test host.
            if cfg!(feature = "test-scratch")
                && parent == Path::new("/tmp")
                && !view
                    .local_paths
                    .iter()
                    .any(|local| local.starts_with(&path))
            {
                continue;
            }
            self.check_path(&path)?;
            if let Err(why) = self.add_entry(&path, entry.file_type()?.is_symlink(), argv, view)
                && why.kind() != io::ErrorKind::NotFound
            {
                return Err(why);
            }
        }
        Ok(())
    }

    fn add_entry(
        &self,
        path: &Path,
        link: bool,
        argv: &mut Vec<OsString>,
        view: &mut ToolView,
    ) -> io::Result<()> {
        if link {
            argv.extend([
                "--symlink".into(),
                std::fs::read_link(path)?.into_os_string(),
                path.as_os_str().into(),
            ]);
        } else {
            let fd = pinned(path)?;
            self.check_source(&fd, false)?;
            bind(argv, &fd, path, "--ro-bind-fd")?;
            view.descriptors.push(fd);
        }
        view.bound.push(path.to_path_buf());
        Ok(())
    }

    pub(super) fn check_source(&self, fd: impl AsFd, private_tmp: bool) -> io::Result<()> {
        let path = std::fs::read_link(format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd()))?;
        self.reject_overlap(&path, private_tmp)
    }

    pub(super) fn check_path(&self, path: &Path) -> io::Result<()> {
        self.reject_overlap(path, false)
    }

    fn reject_overlap(&self, path: &Path, private_tmp: bool) -> io::Result<()> {
        for root in &self.mounts {
            if overlaps(&root.path, path)
                && !(private_tmp && root.own_tmp_exception && path.starts_with(&root.path))
            {
                return Err(root.refused(path));
            }
        }
        Ok(())
    }

    /// Mountinfo names roots within each filesystem even for bind aliases.
    pub(super) fn check_mounts(
        &self,
        table: &[u8],
        temporary: Option<&HostTemporary>,
    ) -> io::Result<()> {
        for root in &self.mounts {
            if let Some(backing) = &root.backing {
                backing.check_mounts(table, |candidate, point| {
                    if root.own_tmp_exception
                        && temporary.is_some_and(|temp| temp.is_private_bind(candidate, point))
                    {
                        return Ok(());
                    }
                    Err(root.refused(point))
                })?;
            }
        }
        Ok(())
    }
}

impl ExcludedRoot {
    fn output(path: &Path, own_tmp_exception: bool) -> io::Result<Self> {
        let backing = match pinned(path) {
            Ok(fd) => Some(Backing::identify(path, fd)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(io::Error::other(format!(
                    "cannot identify excluded output parent `{}`: {error}",
                    path.display()
                )));
            }
        };
        Ok(Self {
            path: path.to_owned(),
            backing,
            own_tmp_exception,
        })
    }

    fn refused(&self, path: &Path) -> io::Error {
        io::Error::other(format!(
            "mount `{}` covers the excluded fastgate root `{}`",
            path.display(),
            self.path.display()
        ))
    }
}

#[derive(Default)]
struct ToolView {
    descriptors: Vec<OwnedFd>,
    split: Vec<PathBuf>,
    bound: Vec<PathBuf>,
    local_paths: Vec<PathBuf>,
    hide_tmp: bool,
    scaffold: BTreeSet<PathBuf>,
    masked: BTreeSet<PathBuf>,
}

impl ToolView {
    fn check_declared(&self, declared: &[PathBuf]) -> io::Result<()> {
        for path in declared {
            if self.split.iter().any(|split| path.starts_with(split))
                && !self.bound.iter().any(|bound| path.starts_with(bound))
            {
                return Err(io::Error::other(format!(
                    "declared prepare path `{}` is outside the bound tool view",
                    path.display()
                )));
            }
        }
        Ok(())
    }
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn private_entry(name: &OsStr) -> bool {
    matches!(name.as_encoded_bytes(), b".env" | b".cswap")
}

#[cfg(test)]
mod inaccessible;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_bind_alias_to_the_hidden_mounts() {
        let views = ExcludedMounts {
            mounts: vec![ExcludedRoot {
                path: "/dev/shm/fast-gate-views-1000".into(),
                backing: Some(Backing {
                    device: b"0:29".to_vec(),
                    path: "/fast-gate-views-1000".into(),
                }),
                own_tmp_exception: false,
            }],
        };
        assert!(views.check_path(Path::new("/dev/shm")).is_err());
        assert!(views.check_path(Path::new("/dev/shm/fixture")).is_ok());
        assert!(
            views
                .check_mounts(b"25 1 0:29 / /public-alias ro - tmpfs tmpfs rw\n", None)
                .is_err()
        );
        assert!(
            views
                .check_mounts(b"25 1 0:29 /fixture /scratch rw - tmpfs tmpfs rw\n", None)
                .is_ok()
        );
    }

    #[test]
    fn reader_output_roots_reject_disk_and_ram_aliases_except_the_exact_private_tmp() {
        let disk = ExcludedRoot {
            path: "/home/sid/queue/.fastgate-outputs".into(),
            backing: Some(Backing {
                device: b"8:5".to_vec(),
                path: "/sid/queue/.fastgate-outputs".into(),
            }),
            own_tmp_exception: false,
        };
        let ram = ExcludedRoot {
            path: "/tmp/.fastgate-1000".into(),
            backing: Some(Backing {
                device: b"0:29".to_vec(),
                path: "/.fastgate-1000".into(),
            }),
            own_tmp_exception: true,
        };
        let temp = HostTemporary {
            host: Backing {
                device: b"0:29".to_vec(),
                path: "/".into(),
            },
            granted: Backing {
                device: b"0:29".to_vec(),
                path: "/.fastgate-1000/owned/data".into(),
            },
        };
        let views = ExcludedMounts {
            mounts: vec![disk, ram],
        };
        assert!(views.check_path(Path::new("/home/sid/queue")).is_err());
        assert!(
            views
                .check_path(Path::new("/tmp/.fastgate-1000/alien"))
                .is_err()
        );
        for row in [
            b"25 1 8:5 /sid/queue /alias ro - ext4 /dev/disk rw\n".as_slice(),
            b"25 1 0:29 /.fastgate-1000/alien /alias ro - tmpfs tmpfs rw\n",
            b"25 1 0:29 /.fastgate-1000/owned/data /alias ro - tmpfs tmpfs rw\n",
        ] {
            assert!(views.check_mounts(row, Some(&temp)).is_err());
        }
        let private = b"25 1 0:29 /.fastgate-1000/owned/data /tmp rw - tmpfs tmpfs rw\n";
        assert!(views.check_mounts(private, Some(&temp)).is_ok());
        assert!(views.check_mounts(private, None).is_err());
    }

    #[test]
    fn a_reader_accepts_only_its_private_tmp_bind() {
        let temp = HostTemporary {
            host: Backing {
                device: b"0:29".to_vec(),
                path: "/".into(),
            },
            granted: Backing {
                device: b"0:29".to_vec(),
                path: "/owned/data".into(),
            },
        };
        assert!(
            temp.check_mounts(b"25 1 0:29 /owned/data /tmp rw - tmpfs tmpfs rw\n")
                .is_ok()
        );
        assert!(
            temp.check_mounts(b"25 1 0:29 / /tmp ro - tmpfs tmpfs rw\n")
                .is_err()
        );
        assert!(
            temp.check_mounts(b"25 1 0:29 /other /alias ro - tmpfs tmpfs rw\n")
                .is_err()
        );
    }

    #[test]
    fn a_late_declared_sibling_is_not_in_the_frozen_view() {
        let view = ToolView {
            split: vec!["/run/user/1000".into()],
            bound: vec!["/run/user/1000/known".into()],
            ..ToolView::default()
        };
        assert!(
            view.check_declared(&["/run/user/1000/known/input".into()])
                .is_ok()
        );
        assert!(
            view.check_declared(&["/run/user/1000/late/input".into()])
                .is_err()
        );
        assert!(
            view.check_declared(&["/run/user/1000/*/input".into()])
                .is_err()
        );
    }
}
