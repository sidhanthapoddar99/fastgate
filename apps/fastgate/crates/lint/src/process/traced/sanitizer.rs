//! Known sanitizer launches use the ordinary capture. Leak checking uses ptrace itself.

use rustix::fs::{Access, AtFlags, CWD, Mode, OFlags, ResolveFlags, accessat, openat2};
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

pub(super) fn requested(command: &Command) -> bool {
    ["ASAN_OPTIONS", "LSAN_OPTIONS"]
        .iter()
        .any(|name| env(command, name).is_some())
        || [
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_BUILD_RUSTFLAGS",
            "RUSTFLAGS",
            "CFLAGS",
            "CXXFLAGS",
        ]
        .iter()
        .filter_map(|name| env(command, name))
        .any(|words| flags(&words.to_string_lossy()))
        || command.get_args().any(|arg| flags(&arg.to_string_lossy()))
        || linked_runtime(command)
}

/// Recognize common directly linked tools quickly. A wrapper can still launch an instrumented
/// child that the native launch does not name.
fn linked_runtime(command: &Command) -> bool {
    let program = Path::new(command.get_program());
    let cwd = command.get_current_dir().unwrap_or_else(|| Path::new("."));
    let found = if program.as_os_str().as_bytes().contains(&b'/') {
        Some(cwd.join(program))
    } else {
        env(command, "PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| cwd.join(dir).join(program))
                .find(|candidate| {
                    !fastgate_observe::forbidden(candidate)
                        && candidate.is_file()
                        && accessat(CWD, candidate, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
                })
        })
    };
    let Some(file) = found.and_then(|path| open_program(&path)) else {
        return false;
    };
    let mut prefix = Vec::new();
    file.take(64 * 1024).read_to_end(&mut prefix).is_ok() && runtime_marker(&prefix)
}

fn open_program(path: &Path) -> Option<File> {
    if fastgate_observe::forbidden(path) {
        return None;
    }
    let path = path.canonicalize().ok()?;
    if fastgate_observe::forbidden(&path) {
        return None;
    }
    let fd = openat2(
        CWD,
        &path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .ok()?;
    let file = File::from(fd);
    file.metadata().ok()?.is_file().then_some(file)
}

fn runtime_marker(prefix: &[u8]) -> bool {
    prefix.starts_with(b"\x7fELF")
        && prefix.split(|byte| *byte == 0).any(|word| {
            word.starts_with(b"libasan.so.")
                || word.starts_with(b"liblsan.so.")
                || matches!(word, b"__asan_init" | b"__lsan_init")
        })
}

fn env(command: &Command, name: &str) -> Option<OsString> {
    match command.get_envs().find(|(key, _)| *key == name) {
        Some((_, value)) => value.map(OsString::from),
        None => std::env::var_os(name),
    }
}

fn flags(words: &str) -> bool {
    words
        .split(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '\x1f' | '\'' | '"'))
        .filter_map(|flag| {
            flag.trim_start_matches('-')
                .trim_start_matches('Z')
                .strip_prefix("sanitizer=")
                .or_else(|| flag.strip_prefix("-fsanitize="))
        })
        .flat_map(|names| names.split(','))
        .any(|name| matches!(name, "address" | "leak"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_rust_and_clang_encodings_of_address_and_leak_sanitizers() {
        for words in [
            "-Zsanitizer=address",
            "-Z\x1fsanitizer=leak",
            "-O2 -fsanitize=undefined,address",
            "-C link-arg=-z -fsanitize=leak",
        ] {
            assert!(flags(words), "{words}");
        }
        assert!(!flags("-Zsanitizer=thread -fsanitize=undefined"));
    }

    #[test]
    fn command_environment_applies_before_the_launch_is_traced() {
        let mut command = Command::new("checker");
        command.env("CARGO_ENCODED_RUSTFLAGS", "-Z\x1fsanitizer=address");
        assert!(requested(&command));
        command.env_remove("CARGO_ENCODED_RUSTFLAGS");
        assert!(env(&command, "CARGO_ENCODED_RUSTFLAGS").is_none());
    }

    #[test]
    fn recognizes_direct_runtime_markers_in_elf_programs() {
        for program in [
            b"\x7fELF\0liblsan.so.0\0more".as_slice(),
            b"\x7fELF\0libasan.so.8\0more".as_slice(),
            b"\x7fELF\0__asan_init\0more".as_slice(),
        ] {
            assert!(runtime_marker(program));
        }
        assert!(!runtime_marker(b"#!/bin/sh\0libasan.so.8\0"));
    }
}
