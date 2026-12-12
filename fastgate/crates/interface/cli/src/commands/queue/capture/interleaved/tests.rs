//! The interleaved filter: each view's credentials, what it holds back, and its pipes.

use super::*;
use std::sync::Mutex;
use std::time::Instant;

/// A sink that records each write with the stream it came from, in the order written.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<Written>>>);

/// One write a sink took, with the stream it came from.
type Written = (Stream, Vec<u8>);

struct Part(Seen, Stream);

impl Write for Part {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut seen = self.0.0.lock().expect("sink");
        seen.push((self.1, buf.to_vec()));
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seen {
    fn together(&self) -> Vec<u8> {
        let seen = self.0.lock().expect("sink");
        seen.iter().flat_map(|(_, bytes)| bytes.clone()).collect()
    }
    fn stream(&self, from: Stream) -> Vec<u8> {
        let seen = self.0.lock().expect("sink");
        seen.iter()
            .filter(|(stream, _)| *stream == from)
            .flat_map(|(_, bytes)| bytes.clone())
            .collect()
    }
}

fn sinks(seen: &Seen) -> [Sink; 2] {
    [
        Box::new(Part(seen.clone(), 0)),
        Box::new(Part(seen.clone(), 1)),
    ]
}

fn tagged(parts: &[(Stream, &[u8])]) -> Pending {
    let mut pending = Pending::default();
    for (from, bytes) in parts {
        pending.push(*from, bytes);
    }
    pending
}

const ENDED: [bool; 2] = [false, false];
const OPEN: [bool; 2] = [true, true];

#[test]
fn a_credential_split_across_the_two_streams_is_masked_in_both() {
    let seen = Seen::default();
    let mut sinks = sinks(&seen);
    let secrets = vec![b"opaque-token".to_vec()];
    let mut pending = tagged(&[(0, b"out: opaque"), (1, b"-token :err")]);
    write_tagged(&mut sinks, &mut pending, &secrets, ENDED).expect("filter");
    assert_eq!(seen.together(), b"out: [redacted] :err");
    assert_eq!(seen.stream(0), b"out: [redacted]");
    assert_eq!(seen.stream(1), b" :err");
    assert!(pending.bytes.is_empty() && pending.from.is_empty());
}

#[test]
fn each_clean_byte_reaches_the_sink_of_its_own_stream_in_order() {
    let seen = Seen::default();
    let mut sinks = sinks(&seen);
    let mut pending = tagged(&[(0, b"a"), (1, b"b"), (0, b"cd")]);
    write_tagged(&mut sinks, &mut pending, &[b"zz".to_vec()], ENDED).expect("filter");
    let seen = seen.0.lock().expect("sink").clone();
    assert_eq!(
        seen,
        [(0, b"a".to_vec()), (1, b"b".to_vec()), (0, b"cd".to_vec())]
    );
}

/// Waits until the sinks together hold `want`, or fails after a bound.
fn wait_for(seen: &Seen, want: &[u8]) {
    let end = Instant::now() + Duration::from_secs(10);
    while !seen.together().starts_with(want) {
        assert!(Instant::now() < end, "the filter never wrote {want:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_credential_written_half_to_stdout_then_half_to_stderr_never_passes() {
    let seen = Seen::default();
    let (out, mut out_writer) = pipe::pair().expect("stdout pipe");
    let (err, mut err_writer) = pipe::pair().expect("stderr pipe");
    let capture =
        filter_pipes([out, err], sinks(&seen), vec![b"opaque-token".to_vec()]).expect("start");
    out_writer.write_all(b"before opaque").expect("stdout");
    // The first half is with the filter before the second half is written.
    wait_for(&seen, b"be");
    err_writer.write_all(b"-token after").expect("stderr");
    drop((out_writer, err_writer));
    assert!(super::super::finish_all(vec![capture]).is_empty());
    assert_eq!(seen.together(), b"before [redacted] after");
    assert_eq!(seen.stream(1), b" after");
}

#[test]
fn a_credential_written_to_one_stream_in_pieces_around_the_other_stream_is_masked() {
    let secrets = vec![b"opaque-token".to_vec()];
    let seen = Seen::default();
    let mut sinks = sinks(&seen);
    let mut pending = Pending::default();
    for (from, bytes) in [(1, &b"err: opaque"[..]), (0, b"hello"), (1, b"-token")] {
        pending.push(from, bytes);
        write_tagged(&mut sinks, &mut pending, &secrets, OPEN).expect("filter");
    }
    write_tagged(&mut sinks, &mut pending, &secrets, ENDED).expect("filter");
    assert_eq!(seen.stream(1), b"err: [redacted]");
    assert_eq!(seen.stream(0), b"hello");
    assert!(pending.bytes.is_empty() && pending.hidden.is_empty());
}

#[test]
fn a_tail_that_begins_no_credential_holds_back_nothing() {
    let seen = Seen::default();
    let mut sinks = sinks(&seen);
    let mut pending = tagged(&[(1, b"warning: slow\n"), (0, b"case one passed\n")]);
    write_tagged(&mut sinks, &mut pending, &[b"opaque-token".to_vec()], OPEN).expect("filter");
    assert_eq!(seen.together(), b"warning: slow\ncase one passed\n");
    assert!(pending.bytes.is_empty());
}

#[test]
fn a_tail_that_begins_a_credential_waits_for_the_bytes_that_decide_it() {
    let secrets = vec![b"opaque-token".to_vec()];
    let seen = Seen::default();
    let mut sinks = sinks(&seen);
    let mut pending = tagged(&[(1, b"err opaq"), (0, b"out")]);
    write_tagged(&mut sinks, &mut pending, &secrets, OPEN).expect("filter");
    assert_eq!(seen.together(), b"err ");
    pending.push(1, b"ue-token!");
    write_tagged(&mut sinks, &mut pending, &secrets, OPEN).expect("filter");
    assert_eq!(seen.stream(1), b"err [redacted]!");
    assert_eq!(seen.stream(0), b"out");
}

#[test]
fn one_stream_alone_is_filtered_as_the_single_stream_filter_does() {
    let secrets = vec![b"abcab".to_vec(), b"aa".to_vec()];
    let input = b"xaaab abcabcab aaaa abcab";
    for cut in 1..input.len() {
        let mut alone = Vec::new();
        let mut whole = input.to_vec();
        super::super::write_filtered(&mut alone, &mut whole, &secrets, 0).expect("filter");
        let seen = Seen::default();
        let mut sinks = sinks(&seen);
        let mut pending = Pending::default();
        for piece in input.chunks(cut) {
            pending.push(0, piece);
            write_tagged(&mut sinks, &mut pending, &secrets, [true, false]).expect("filter");
        }
        write_tagged(&mut sinks, &mut pending, &secrets, ENDED).expect("filter");
        assert_eq!(seen.stream(0), alone, "cut every {cut} bytes");
    }
}

#[test]
fn a_credential_written_to_stderr_in_pieces_around_stdout_never_passes() {
    let seen = Seen::default();
    let (out, mut out_writer) = pipe::pair().expect("stdout pipe");
    let (err, mut err_writer) = pipe::pair().expect("stderr pipe");
    let capture =
        filter_pipes([out, err], sinks(&seen), vec![b"opaque-token".to_vec()]).expect("start");
    // Each piece is with the filter before the next is written, as far as a pause can tell;
    // nothing is written yet that would show it, and any order must mask the credential.
    let pause = || std::thread::sleep(Duration::from_millis(200));
    err_writer.write_all(b"opaque").expect("stderr");
    pause();
    out_writer.write_all(b"hello").expect("stdout");
    pause();
    err_writer.write_all(b"-token").expect("stderr");
    drop((out_writer, err_writer));
    assert!(super::super::finish_all(vec![capture]).is_empty());
    assert_eq!(seen.stream(0), b"hello");
    assert_eq!(seen.stream(1), b"[redacted]");
}

#[test]
fn a_closed_stream_reaches_its_sink_whole_when_the_other_never_closes() {
    let seen = Seen::default();
    let (out, mut out_writer) = pipe::pair().expect("stdout pipe");
    let (err, err_writer) = pipe::pair().expect("stderr pipe");
    let capture =
        filter_pipes([out, err], sinks(&seen), vec![b"opaque-token".to_vec()]).expect("start");
    out_writer.write_all(b"final line opaq").expect("stdout");
    drop(out_writer);
    wait_until(|| seen.stream(0).starts_with(b"final line "));
    let faults = super::super::finish_all(vec![capture]);
    drop(err_writer);
    let kinds: Vec<_> = faults.iter().map(io::Error::kind).collect();
    assert_eq!(kinds, [ErrorKind::TimedOut]);
    assert_eq!(seen.stream(0), b"final line opaq");
}

/// Waits until `ready` holds, or fails after a bound.
fn wait_until(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < end, "the filter never got there");
        std::thread::sleep(Duration::from_millis(5));
    }
}
