use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use std::io::{BufRead, BufReader};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The fake client exits while a child still owns its capture pipes. The fixture owns
/// the other socket end, so dropping it also releases the holder during unwinding.
pub(crate) fn pipe_holding_client() -> (Command, PipeHolder) {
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
        .stdin(Stdio::from(OwnedFd::from(input)));
    (client, PipeHolder(control))
}

pub(crate) struct PipeHolder(UnixStream);

impl PipeHolder {
    pub(crate) fn release(self) {
        let mut receipt = String::new();
        BufReader::new(&self.0)
            .read_line(&mut receipt)
            .expect("the client reported its holder");
        let pid = Pid::from_raw(receipt.trim().parse().expect("holder PID")).expect("positive PID");
        // The fake client reports its own child while that child awaits this socket.
        let pin = pidfd_open(pid, PidfdFlags::empty()).expect("pin the held fixture child");
        self.0
            .shutdown(Shutdown::Write)
            .expect("close the release side");
        let end = Instant::now() + Duration::from_secs(3);
        let mut events = [PollFd::new(&pin, PollFlags::IN)];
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
