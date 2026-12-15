//! The passes kept under program keys: one empty file per key in a folder of the project's, which
//! every checkout of the project shares.

use super::Key;
use std::path::{Path, PathBuf};

/// Past this many kept passes the folder starts empty again, so it never grows without end.
const MOST: usize = 100_000;

/// Whether a run may answer a program from its kept pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Every program runs, as with `--no-cache`.
    Off,
    /// Every program runs, and the run says which ones would have kept their pass.
    Shadow,
    /// A kept pass answers, but for one draw in `sample`, which runs to check it.
    On { sample: u32 },
}

/// What a run does with one program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// No pass is kept under its key, or reuse is off: it runs.
    Run,
    /// Its kept pass answers.
    Kept,
    /// A pass is kept, and it runs to check it: a sample, or a shadow run.
    Check,
}

/// The kept passes of one project's programs.
pub struct Passes {
    dir: PathBuf,
}

impl Passes {
    /// The passes in `dir`, which is made when the first pass is stored.
    pub fn open(dir: &Path) -> Self {
        let full =
            std::fs::read_dir(dir).is_ok_and(|entries| entries.take(MOST + 1).count() > MOST);
        if full {
            // Losing them costs runs, never an answer.
            let _ = std::fs::remove_dir_all(dir);
        }
        Self {
            dir: dir.to_path_buf(),
        }
    }

    fn file(&self, key: &Key) -> PathBuf {
        self.dir.join(key.as_str())
    }

    /// What a run in `mode` does with the program of `key`. `draw` says whether this one is a
    /// sample, and is asked only when a pass is kept.
    pub fn look(&self, key: &Key, mode: Mode, draw: &mut dyn FnMut(u32) -> bool) -> Look {
        if mode == Mode::Off || !self.file(key).is_file() {
            return Look::Run;
        }
        match mode {
            Mode::On { sample } if !draw(sample) => Look::Kept,
            _ => Look::Check,
        }
    }

    pub fn store(&self, key: &Key) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|why| format!("{}: {why}", self.dir.display()))?;
        // The file is whole or absent, and only whether it is there counts.
        fastgate_base::fs::atomic::write_unflushed(&self.file(key), b"").map_err(|why| why.cause)
    }

    /// Drops the pass of `key`, after a run of its program did not pass.
    pub fn forget(&self, key: &Key) {
        let _ = std::fs::remove_file(self.file(key));
    }
}

/// Whether a program's pass may be stored: it passed on its first attempt, and its key after the
/// run is the key it ran under, so nothing it rests on changed while it ran.
pub fn storable(passed_first: bool, before: &Key, after: Option<&Key>) -> bool {
    passed_first && after == Some(before)
}
