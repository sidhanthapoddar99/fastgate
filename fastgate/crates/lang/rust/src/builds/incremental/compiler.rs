//! Forward rustc output as it arrives so Cargo can pipeline downstream crates.
//! Suppress only a full-device diagnostic that this wrapper can recover from.

use super::{argument, outputs, spill::Spill};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

pub(super) struct Session {
    pub index: usize,
    pub source: PathBuf,
    pub ram: PathBuf,
    pub notes: Option<File>,
    pub output: Option<File>,
}

impl Session {
    pub(super) fn run(mut self, compiler: &OsStr, words: &mut [OsString]) -> io::Result<ExitCode> {
        let mut spill = None;
        if self.notes.is_some() {
            self.set(words, &self.ram)?;
        } else {
            spill = self.on_disk(words)?;
        }
        let mut run = Command::new(compiler);
        run.args(&*words);
        let started = std::time::Instant::now();
        let status = if self.output.is_some() || self.notes.is_some() {
            retry(&mut run, || {
                let _ = fastgate_queue::builds::packages::retry(&self.ram);
                if let Some(pin) = self.output.take() {
                    drop(pin);
                    let out = argument(words, "--out-dir").ok_or(io::ErrorKind::InvalidInput)?;
                    outputs::retry(Path::new(out))?;
                }
                if self.notes.take().is_some() {
                    spill = self.on_disk(words)?;
                }
                fastgate_base::launch::status(Command::new(compiler).args(&*words))
            })?
        } else {
            fastgate_base::launch::status(&mut run)?
        };
        let elapsed = started.elapsed();
        let published = match spill.as_ref().map(Spill::finish).transpose() {
            Ok(result) => result.unwrap_or(false),
            Err(why) => {
                eprintln!("fastgate: could not keep new notes: {why}");
                false
            }
        };
        if status.success() && (self.notes.is_some() || published) {
            fastgate_queue::builds::packages::policy::compiled(
                &self.ram,
                self.notes.is_some().then_some(elapsed),
            )?;
        }
        Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
    }

    fn on_disk(&self, words: &mut [OsString]) -> io::Result<Option<Spill>> {
        let spill = if self.ram.try_exists()? {
            match Spill::open(&self.ram, &self.source) {
                Ok(spill) => Some(spill),
                Err(_) if !self.ram.try_exists()? => None,
                Err(why) => return Err(why),
            }
        } else {
            None
        };
        let path = spill.as_ref().map_or(self.source.as_path(), Spill::path);
        self.set(words, path)?;
        Ok(spill)
    }

    fn set(&self, words: &mut [OsString], path: &Path) -> io::Result<()> {
        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        words[self.index] = format!("incremental={path}").into();
        Ok(())
    }
}

fn retry(
    command: &mut Command,
    disk: impl FnOnce() -> io::Result<ExitStatus>,
) -> io::Result<ExitStatus> {
    let mut child = fastgate_base::launch::spawn(command.stderr(Stdio::piped()))?;
    let mut input = BufReader::new(child.stderr.take().expect("piped compiler"));
    let mut line = Vec::new();
    let mut full = false;
    let mut stderr = io::stderr().lock();
    loop {
        line.clear();
        if input.by_ref().take(1 << 20).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        full |= std::str::from_utf8(&line).is_ok_and(|text| {
            text.contains("No space left on device (os error 28)")
                && (text.starts_with("error") || text.contains(r#""level":"error""#))
        });
        if !full {
            stderr.write_all(&line)?;
        }
    }
    let status = child.wait()?;
    if full && !status.success() && status.code().is_some() {
        drop(stderr);
        disk()
    } else {
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_full_compiler_is_repeated_once_and_the_second_exit_decides() {
        let mut failed = Command::new("sh");
        failed.args([
            "-c",
            "echo 'error: No space left on device (os error 28)' >&2; exit 1",
        ]);
        let status = retry(&mut failed, || {
            fastgate_base::launch::status(Command::new("sh").args(["-c", "exit 7"]))
        })
        .unwrap();
        assert_eq!(status.code(), Some(7));
        let status = retry(&mut Command::new("false"), || {
            panic!("retried a real failure")
        })
        .unwrap();
        assert_eq!(status.code(), Some(1));
    }
}
