//! A single-file pytest invocation gets a fresh child of an isolated interpreter.

use std::io::{self, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn args(argv: &[String]) -> Option<(&str, &[String])> {
    let (program, args) = argv.split_first()?;
    let executable = Path::new(program).file_name()?.to_str()?;
    if !executable.starts_with("python") {
        return None;
    }
    let args = match args {
        [isolated, module, name, rest @ ..]
            if isolated == "-I" && module == "-m" && name == "pytest" =>
        {
            rest
        }
        [isolated, bytecode, module, name, rest @ ..]
            if isolated == "-I" && bytecode == "-B" && module == "-m" && name == "pytest" =>
        {
            rest
        }
        _ => return None,
    };
    let (file, options) = args.split_last()?;
    if file.starts_with('-')
        || Path::new(file).extension().is_none_or(|ext| ext != "py")
        || !options.iter().all(|flag| {
            matches!(
                flag.as_str(),
                "-q" | "-qq"
                    | "-v"
                    | "-vv"
                    | "--quiet"
                    | "--disable-warnings"
                    | "--color=no"
                    | "--tb=short"
            )
        })
    {
        return None;
    }
    Some((program, args))
}

pub(super) fn eligible(argv: &[String]) -> bool {
    args(argv).is_some()
}

pub(super) struct Parent {
    child: Child,
    commands: ChildStdin,
    pub(super) results: ChildStdout,
}

impl Parent {
    pub(super) fn start(argv: &[String]) -> io::Result<Self> {
        let (program, args) =
            args(argv).ok_or_else(|| io::Error::other("not a single-file pytest invocation"))?;
        let mut child = Command::new(program)
            .args(["-I", "-B", "-u", "-c", include_str!("pytest.py")])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let commands = child.stdin.take().expect("piped stdin");
        let results = child.stdout.take().expect("piped stdout");
        use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
        fcntl_setfl(&results, fcntl_getfl(&results)? | OFlags::NONBLOCK)?;
        Ok(Self {
            child,
            commands,
            results,
        })
    }

    pub(super) fn check(&mut self) -> io::Result<()> {
        self.commands.write_all(&[1])
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
