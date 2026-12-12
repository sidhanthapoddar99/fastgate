//! Keeping a workload's piped report in the sealed file its starter made. The file holds a seal the
//! workload must find before it reports. A workload whose output comes through a pipe cannot read
//! the file, so it writes the seal first; the output is kept only when it starts with the seal the
//! file holds, and then without it, so the file reads as if the workload had written it itself.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

const CHANGED: &str = "the execution recipe changed while the job waited";

/// Replaces `report`'s seal with `out` past its echo of that seal. Output that does not start with
/// the seal is refused, and the file is left empty, so nothing of it certifies anything.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(super) fn keep(report: &mut File, out: &[u8]) -> io::Result<()> {
    report.seek(SeekFrom::Start(0))?;
    let mut seal = Vec::new();
    report.read_to_end(&mut seal)?;
    report.set_len(0)?;
    report.seek(SeekFrom::Start(0))?;
    let Some(rest) = out.strip_prefix(seal.as_slice()) else {
        return Err(io::Error::other(CHANGED));
    };
    report.write_all(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(seal: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(seal).unwrap();
        file.rewind().unwrap();
        file
    }

    fn contents(file: &mut File) -> Vec<u8> {
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn output_that_echoes_the_seal_is_kept_without_it() {
        let mut file = sealed(&[7; 32]);
        let mut out = vec![7; 32];
        out.extend_from_slice(b"result");
        keep(&mut file, &out).unwrap();
        assert_eq!(contents(&mut file), b"result");
    }

    #[test]
    fn output_with_another_seal_is_refused_and_nothing_of_it_survives() {
        let mut file = sealed(&[7; 32]);
        let mut out = vec![9; 32];
        out.extend_from_slice(b"result");
        let error = keep(&mut file, &out).expect_err("a foreign seal");
        assert_eq!(error.to_string(), CHANGED);
        assert!(contents(&mut file).is_empty());
    }

    #[test]
    fn output_shorter_than_the_seal_is_refused() {
        let mut file = sealed(&[7; 32]);
        assert!(keep(&mut file, &[7; 31]).is_err());
        assert!(contents(&mut file).is_empty());
    }
}
