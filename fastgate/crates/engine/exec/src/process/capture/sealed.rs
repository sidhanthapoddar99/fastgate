//! Handing on what a workload printed through a pipe. A report goes to the sealed file its starter made. The file holds a seal the
//! workload must find before it reports, and may hand it more after the seal. A workload whose output comes through a pipe cannot read
//! the file, so it writes the seal first; the output is kept only when it starts with the seal the
//! file holds, and then without it, so the file reads as if the workload had written it itself.

use super::Sink;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

const CHANGED: &str = "the execution recipe changed while the job waited";

/// Writes what a workload printed to where its caller reads it. Only a report must arrive: the rest
/// explains a failure, so losing it never changes how the workload ended.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(super) fn deliver(sink: Sink, out: &[u8], err: &[u8]) -> io::Result<()> {
    match sink {
        Sink::Report { mut file, seal } => keep(&mut file, seal, out),
        Sink::Both(mut file) => {
            let _ = file.write_all(out).and_then(|()| file.write_all(err));
            Ok(())
        }
        Sink::Piped(mut pipe) => {
            let _ = pipe.write_all(out).and_then(|()| pipe.write_all(err));
            Ok(())
        }
    }
}

/// Replaces all that `report` holds with `out` past its echo of the seal, the file's first `length`
/// bytes. Output that does not start with the seal is refused, and so is a file too short to hold
/// one. The file is then left empty, so nothing of it certifies anything.
fn keep(report: &mut File, length: usize, out: &[u8]) -> io::Result<()> {
    report.seek(SeekFrom::Start(0))?;
    let mut seal = Vec::new();
    report.take(length as u64).read_to_end(&mut seal)?;
    report.set_len(0)?;
    report.seek(SeekFrom::Start(0))?;
    let echoed = out.strip_prefix(seal.as_slice());
    let Some(rest) = echoed.filter(|_| seal.len() == length) else {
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
        keep(&mut file, 32, &out).unwrap();
        assert_eq!(contents(&mut file), b"result");
    }

    #[test]
    fn what_the_file_hands_the_workload_after_its_seal_is_not_part_of_the_seal() {
        let mut file = sealed(&[&[7; 32][..], b"known"].concat());
        let mut out = vec![7; 32];
        out.extend_from_slice(b"result");
        keep(&mut file, 32, &out).unwrap();
        assert_eq!(contents(&mut file), b"result");
    }

    #[test]
    fn output_with_another_seal_is_refused_and_nothing_of_it_survives() {
        let mut file = sealed(&[7; 32]);
        let mut out = vec![9; 32];
        out.extend_from_slice(b"result");
        let error = keep(&mut file, 32, &out).expect_err("a foreign seal");
        assert_eq!(error.to_string(), CHANGED);
        assert!(contents(&mut file).is_empty());
    }

    #[test]
    fn output_or_a_file_shorter_than_the_seal_is_refused() {
        for (held, out) in [(32, 31), (31, 32), (0, 32)] {
            let mut file = sealed(&vec![7; held]);
            assert!(keep(&mut file, 32, &vec![7; out]).is_err());
            assert!(contents(&mut file).is_empty());
        }
    }

    #[test]
    fn both_streams_reach_a_sink_that_takes_both() {
        let mut file = tempfile::tempfile().unwrap();
        deliver(Sink::Both(file.try_clone().unwrap()), b"out\n", b"err\n").unwrap();
        let (mut pipe, writer) = std::io::pipe().unwrap();
        deliver(Sink::Piped(writer), b"out\n", b"err\n").unwrap();
        let (mut kept, mut piped) = (String::new(), String::new());
        file.rewind().unwrap();
        file.read_to_string(&mut kept).unwrap();
        pipe.read_to_string(&mut piped).unwrap();
        assert_eq!([kept, piped], ["out\nerr\n", "out\nerr\n"]);
    }

    #[test]
    fn only_a_report_that_cannot_be_kept_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("output");
        std::fs::write(&path, "").unwrap();
        let closed = || File::open(&path).unwrap();
        deliver(Sink::Both(closed()), b"out", b"err").unwrap();
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        deliver(Sink::Piped(writer), b"out", b"err").unwrap();
        let report = Sink::Report {
            file: closed(),
            seal: 0,
        };
        assert!(deliver(report, b"out", b"err").is_err());
    }
}
