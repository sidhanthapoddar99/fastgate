use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Instant;

pub(super) type Pipe = mpsc::Receiver<io::Result<Vec<u8>>>;

pub(super) fn output_pipes(
    stdout: impl Read + Send + 'static,
    stderr: impl Read + Send + 'static,
    limit: usize,
) -> io::Result<(Pipe, Pipe)> {
    let available = Arc::new(AtomicUsize::new(limit));
    Ok((
        read_pipe(stdout, Arc::clone(&available))?,
        read_pipe(stderr, available)?,
    ))
}

fn read_pipe(
    mut source: impl Read + Send + 'static,
    available: Arc<AtomicUsize>,
) -> io::Result<Pipe> {
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("case output".into())
        .spawn(move || {
            let result = collect(&mut source, &available);
            let _ = send.send(result);
        })?;
    Ok(receive)
}

fn collect(source: &mut impl Read, available: &AtomicUsize) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    let mut cut = false;
    loop {
        let count = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let before = available
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                Some(left.saturating_sub(count))
            })
            .expect("the update never declines");
        output.extend_from_slice(&buffer[..count.min(before)]);
        cut |= count > before;
    }
    if cut {
        return Err(io::Error::other("case output exceeded its capture budget"));
    }
    Ok(output)
}

pub(super) fn finish(pipe: Pipe, deadline: Instant) -> io::Result<Vec<u8>> {
    pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|error| io::Error::other(format!("case output did not close: {error}")))?
}
