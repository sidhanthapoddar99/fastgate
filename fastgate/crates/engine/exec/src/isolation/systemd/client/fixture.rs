use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use std::io::{BufRead, BufReader};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The fake client exits while a child still owns its capture pipes. Waits for the holder's PID
/// before returning so the caller's deadline starts only once the pipe is held.
pub(crate) fn pipe_holding_client() -> (Child, PipeHolder) {
    let (control, input) = UnixStream::pair().expect("holder control socket");
    control
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("bound the fixture's exit check");
    let mut client = Command::new("sh");
    client
        .args([
            "-c",
            r#"exec 3<&0
(IFS= read -r release <&3) &
printf '%s\n' "$!" >&3
exit 0"#,
        ])
        .stdin(Stdio::from(OwnedFd::from(input)))
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = client.spawn().expect("spawn pipe-holding client");
    let mut receipt = String::new();
    BufReader::new(&control)
        .read_line(&mut receipt)
        .expect("the client reported its holder");
    let pid = Pid::from_raw(receipt.trim().parse().expect("holder PID")).expect("positive PID");
    // The fake client reports its own child while that child awaits this socket.
    let pin = pidfd_open(pid, PidfdFlags::empty()).expect("pin the held fixture child");
    (child, PipeHolder { control, pin })
}

pub(crate) struct PipeHolder {
    control: UnixStream,
    pin: OwnedFd,
}

impl PipeHolder {
    pub(crate) fn release(self) {
        self.control
            .shutdown(Shutdown::Write)
            .expect("close the release side");
        let end = Instant::now() + Duration::from_secs(3);
        let mut events = [PollFd::new(&self.pin, PollFlags::IN)];
        loop {
            let timeout =
                Timespec::try_from(end.saturating_duration_since(Instant::now())).unwrap();
            match poll(&mut events, Some(&timeout)) {
                Ok(1) if events[0].revents().contains(PollFlags::IN) => break,
                Err(Errno::INTR) if Instant::now() < end => continue,
                result => panic!("fixture child did not exit after release: {result:?}"),
            }
        }
    }
}
