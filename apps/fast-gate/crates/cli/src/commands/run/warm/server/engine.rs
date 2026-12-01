use super::super::{Tool, gradle, identity, mypy, pytest};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

pub(super) struct Engine {
    argv: Vec<String>,
    process: Process,
    gradle_inputs: Option<(Vec<String>, String)>,
}

enum Process {
    Command(Option<Child>),
    Mypy(Option<(Child, File)>),
    Pytest(Option<pytest::Parent>),
}

impl Engine {
    pub(super) fn new(
        tool: Tool,
        mut argv: Vec<String>,
        scratch: &Path,
        width: u32,
    ) -> io::Result<Self> {
        let mut gradle_inputs = None;
        let process = match tool {
            Tool::Gradle if gradle::eligible(&argv) => {
                let (evidence, configuration_cache) = gradle_inputs_at_start(&argv)?;
                gradle_inputs = Some((argv.clone(), evidence));
                argv = gradle::warm(argv, scratch, width, configuration_cache)?;
                Process::Command(None)
            }
            Tool::Pytest if pytest::eligible(&argv) => Process::Pytest(None),
            Tool::Dmypy if mypy::eligible(&argv) => {
                mypy::scope_args(&mut argv, scratch)?;
                Process::Mypy(None)
            }
            _ => return Err(io::Error::other("unsupported warm invocation")),
        };
        Ok(Self {
            argv,
            process,
            gradle_inputs,
        })
    }

    pub(super) fn verify_inputs(&self) -> io::Result<()> {
        if let Some((argv, expected)) = &self.gradle_inputs
            && gradle_inputs_at_start(argv)?.0 != *expected
        {
            return Err(io::Error::other("the warm Gradle inputs changed"));
        }
        Ok(())
    }

    pub(super) fn begin(&mut self) -> io::Result<()> {
        match &mut self.process {
            Process::Command(child) => {
                *child = Some(command(&self.argv).stdout(Stdio::null()).spawn()?);
                Ok(())
            }
            Process::Mypy(child) => {
                let output = capture()?;
                *child = Some((
                    command(&self.argv).stdout(output.try_clone()?).spawn()?,
                    output,
                ));
                Ok(())
            }
            Process::Pytest(parent) => {
                if parent.is_none() {
                    *parent = Some(pytest::Parent::start(&self.argv)?);
                }
                parent.as_mut().expect("initialized parent").check()
            }
        }
    }

    pub(super) fn end(
        &mut self,
        stream: &mut UnixStream,
        cutoff: Instant,
    ) -> io::Result<Option<(i32, Vec<u8>)>> {
        match &mut self.process {
            Process::Command(child) => {
                Ok(end_command(child.take(), stream, cutoff)?.map(|code| (code, Vec::new())))
            }
            Process::Mypy(child) => {
                let (child, output) = child
                    .take()
                    .ok_or_else(|| io::Error::other("no warm command started"))?;
                let Some(exit) = end_command(Some(child), stream, cutoff)? else {
                    return Ok(None);
                };
                Ok(Some((exit, read_capture(output)?)))
            }
            Process::Pytest(parent) => {
                let parent = parent
                    .as_mut()
                    .ok_or_else(|| io::Error::other("no pytest parent started"))?;
                let mut bytes = [0; 4];
                let mut read = 0;
                let code = super::wait(stream, cutoff, || {
                    match parent.results.read(&mut bytes[read..]) {
                        Ok(0) => Err(io::Error::other(
                            "the pytest parent exited without a result",
                        )),
                        Ok(count) => {
                            read += count;
                            Ok((read == bytes.len()).then(|| i32::from_le_bytes(bytes)))
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
                        Err(error) => Err(error),
                    }
                })?;
                Ok((code >= 0).then(|| (code, Vec::new())))
            }
        }
    }
}

fn gradle_inputs_at_start(argv: &[String]) -> io::Result<(String, bool)> {
    let mut inputs = identity::Inputs::default();
    let enabled = gradle::evidence(
        &std::env::current_dir()?,
        argv,
        identity::inherited,
        &mut inputs,
    )?;
    inputs.field(if enabled {
        "config-cache:on"
    } else {
        "config-cache:unchanged"
    });
    Ok((inputs.finish(), enabled))
}

fn command(argv: &[String]) -> Command {
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn end_command(
    child: Option<Child>,
    stream: &mut UnixStream,
    cutoff: Instant,
) -> io::Result<Option<i32>> {
    let mut child = child.ok_or_else(|| io::Error::other("no warm command started"))?;
    let result = super::wait(stream, cutoff, || child.try_wait());
    if result.is_err() {
        let _ = child.kill();
    }
    result.map(|status| status.code())
}

const OUTPUT_LIMIT: u64 = 1 << 20;

fn capture() -> io::Result<File> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    let file = File::from(memfd_create(
        c"fast-gate-warm-output",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?);
    file.set_len(OUTPUT_LIMIT)?;
    fcntl_add_seals(&file, SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)?;
    Ok(file)
}

fn read_capture(mut file: File) -> io::Result<Vec<u8>> {
    let length = file.stream_position()?;
    if length >= OUTPUT_LIMIT {
        return Err(io::Error::other("the warm output reached its size limit"));
    }
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}
