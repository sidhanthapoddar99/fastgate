//! Include the queue-owned temporary directories' metadata in the CTL recipe.

use fast_gate_observe::ordinary::{InputStamp, directory_input};
use fast_gate_queue::launch::TempDirectories;
use std::{ffi::OsString, fs::Metadata, io, path::Path};

pub(super) struct CacheTemp {
    directories: TempDirectories,
    metadata: DirectoryMetadata,
}

impl CacheTemp {
    pub(super) fn current() -> io::Result<Self> {
        let directories = TempDirectories::current()?;
        let metadata = DirectoryMetadata::read(directories.entries())?;
        Ok(Self {
            directories,
            metadata,
        })
    }

    pub(super) fn recipe_marker(current: Option<&Self>) -> OsString {
        current.map_or_else(
            || "unverified temporary directories".into(),
            |temp| temp.metadata.marker(),
        )
    }

    pub(super) fn still_current(&self) -> bool {
        Self::current().is_ok_and(|now| {
            self.directories.same_directories(&now.directories) && now.metadata.0 == self.metadata.0
        })
    }

    pub(super) fn keep_remaining(&self, inputs: &mut Vec<InputStamp>) -> Result<(), &'static str> {
        if !self.still_current() {
            return Err("the queue's temporary directories changed during the test");
        }
        self.metadata.keep_remaining(inputs);
        Ok(())
    }
}

struct DirectoryMetadata([InputStamp; 2]);

impl DirectoryMetadata {
    fn read([(control, cm), (data, dm)]: [(&Path, &Metadata); 2]) -> io::Result<Self> {
        Ok(Self([
            directory_input(control.to_owned(), cm)?,
            directory_input(data.to_owned(), dm)?,
        ]))
    }

    fn marker(&self) -> OsString {
        // The recipe frames this as its own argument and keeps the directory roles in order.
        let [control, data] = &self.0;
        format!(
            "verified temporary directories {:02x?} {:02x?}",
            control.digest(),
            data.digest(),
        )
        .into()
    }

    fn keep_remaining(&self, inputs: &mut Vec<InputStamp>) {
        // Exact metadata stamps are already in the selector. Other names and kinds keep
        // their normal recheck, including data files and directory listings.
        inputs.retain(|input| !self.0.contains(input));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_observe::{InputKind, ordinary::declared_input};
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

    fn read([control, data]: &[PathBuf; 2]) -> DirectoryMetadata {
        let control_meta = fs::symlink_metadata(control).unwrap();
        let data_meta = fs::symlink_metadata(data).unwrap();
        DirectoryMetadata::read([(control, &control_meta), (data, &data_meta)]).unwrap()
    }

    fn make_control(root: &Path, name: &str) -> [PathBuf; 2] {
        let control = root.join(name);
        let data = control.join("data");
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        [control, data]
    }

    #[test]
    fn a_new_queue_directory_name_keeps_its_metadata_key() {
        let root = tempfile::tempdir().unwrap();
        let first = make_control(root.path(), "first");
        let second = make_control(root.path(), "second");
        let prime = read(&first);

        let rebind = read(&second);
        assert_eq!(prime.marker(), rebind.marker());
        fs::set_permissions(&second[1], fs::Permissions::from_mode(0o700)).unwrap();
        let changed = read(&second);
        assert_ne!(prime.marker(), changed.marker());
    }

    #[test]
    fn only_the_matching_metadata_at_the_two_proved_paths_moves_into_the_key() {
        let root = tempfile::tempdir().unwrap();
        let [control, data] = make_control(root.path(), "run");
        let metadata = read(&[control.clone(), data.clone()]);
        let listing =
            declared_input(root.path(), data.clone(), InputKind::DirectoryListing).unwrap();
        let file = data.join("out");
        fs::write(&file, "bytes").unwrap();
        let file = declared_input(root.path(), file, InputKind::Content).unwrap();

        let mut inputs = [control, data]
            .map(|path| declared_input(root.path(), path, InputKind::Metadata).unwrap())
            .to_vec();
        inputs.extend([listing.clone(), file.clone()]);
        metadata.keep_remaining(&mut inputs);
        assert_eq!(inputs, [listing, file]);
    }
}
