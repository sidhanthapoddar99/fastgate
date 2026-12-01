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

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    const BOOTSTRAP: &str = r#"
import sys
import types
import importlib.util

spec = importlib.util.spec_from_file_location("editable", sys.argv[1])
module = importlib.util.module_from_spec(spec)
sys.modules["editable"] = module
spec.loader.exec_module(module)
pytest = types.ModuleType("pytest")
pytest.main = lambda args: module.RESULT
sys.modules["pytest"] = pytest
"#;

    #[test]
    fn editing_a_loaded_module_retires_the_parent_before_a_second_fork() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("editable.py");
        std::fs::write(&source, "RESULT = 0\n").unwrap();
        assert_eq!(commands_after_edit(&source), (0, Vec::new()));
    }

    fn commands_after_edit(source: &std::path::Path) -> (i32, Vec<u8>) {
        let mut parent = Command::new("/usr/bin/python3")
            .args(["-I", "-S", "-B", "-u", "-c"])
            .arg(format!("{BOOTSTRAP}\n{}", include_str!("pytest.py")))
            .arg(source)
            .env_remove("FASTGATE_PYTEST_PRELOAD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The enclosing gate can send its output over a socket, which the parent refuses.
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut commands = parent.stdin.take().unwrap();
        let mut replies = parent.stdout.take().unwrap();
        commands.write_all(&[1]).unwrap();
        let mut status = [0; 4];
        if let Err(error) = replies.read_exact(&mut status) {
            drop(commands);
            let output = parent.wait_with_output().unwrap();
            panic!(
                "no initial pytest status: {error}; parent {}; stderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::write(source, "RESULT = 1 # updated\n").unwrap();
        commands.write_all(&[1]).unwrap();
        drop(commands);
        let mut after_edit = Vec::new();
        replies.read_to_end(&mut after_edit).unwrap();
        let output = parent.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "parent {}; stderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        (i32::from_le_bytes(status), after_edit)
    }
}
