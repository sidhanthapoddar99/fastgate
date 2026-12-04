//! Read live lines on two bounded pipe readers, leaving launch and retirement with the caller.

use super::{
    Failed, Finished, GRACE, POLL, WorkCheck, incomplete, settle, start, start_tree, wait,
};
use std::{
    io::{self, BufRead, BufReader, Read},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    time::{Duration, Instant},
};

const MAX_LINE: u64 = 1024 * 1024;
const PENDING: usize = 16;

#[derive(Clone, Copy)]
pub enum Stream {
    Out,
    Err,
}

type Message = Result<(Stream, String), io::Error>;

pub fn stream(
    command: &mut Command,
    deadline: Instant,
    grace: Duration,
    check: Option<WorkCheck<'_>>,
    each: &mut dyn FnMut(Stream, &str),
) -> Result<Finished, Failed> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut tree = start_tree(command, deadline, check)?;
    let (send, receive) = mpsc::sync_channel(PENDING);
    let started = reader(
        tree.stdout.take().expect("piped stdout"),
        Stream::Out,
        send.clone(),
    )
    .and_then(|()| reader(tree.stderr.take().expect("piped stderr"), Stream::Err, send));
    if let Err(why) = started {
        drop(receive);
        settle(&mut tree);
        return Err(start(why));
    }
    let finished = wait(&mut tree, deadline, grace, &mut || progress(&receive, each))?;
    let deadline = Instant::now() + GRACE;
    loop {
        match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => deliver(line, each)?,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(finished),
            Err(why) => return Err(incomplete(why)),
        }
    }
}

fn reader(
    input: impl Read + Send + 'static,
    stream: Stream,
    send: SyncSender<Message>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("fastgate-pipe-lines".into())
        .spawn(move || {
            let mut input = BufReader::new(input);
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut input).take(MAX_LINE + 1).read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(count) if count as u64 <= MAX_LINE => {
                        if send
                            .send(Ok((stream, String::from_utf8_lossy(&line).into_owned())))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(_) => {
                        let _ = send.send(Err(io::Error::other(
                            "a producer output line exceeded 1 MiB",
                        )));
                        break;
                    }
                    Err(why) => {
                        let _ = send.send(Err(why));
                        break;
                    }
                }
            }
        })?;
    Ok(())
}

fn progress(receive: &Receiver<Message>, each: &mut dyn FnMut(Stream, &str)) -> Result<(), Failed> {
    let yield_at = Instant::now() + POLL;
    while Instant::now() < yield_at {
        match receive.try_recv() {
            Ok(line) => deliver(line, each)?,
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
        }
    }
    Ok(())
}

fn deliver(line: Message, each: &mut dyn FnMut(Stream, &str)) -> Result<(), Failed> {
    let (stream, text) = line.map_err(incomplete)?;
    each(stream, &text);
    Ok(())
}
