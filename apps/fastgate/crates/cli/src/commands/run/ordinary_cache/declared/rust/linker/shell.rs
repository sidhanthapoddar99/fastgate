//! Shell linkers with a statically provable command and search path.

use super::{Dependency, Unkeyable, refusal};
use sha2::{Digest, Sha256};

// These exact drivers link ld in a private -B directory to the resolved Wild binary.
const WILD_DRIVER: [u8; 32] = [
    0x4a, 0xf4, 0xf8, 0x8b, 0xc4, 0xdb, 0x5e, 0x8b, 0x0d, 0xc3, 0x6b, 0xe9, 0x38, 0xeb, 0x9f, 0x24,
    0x28, 0x73, 0x97, 0x2b, 0x68, 0x2d, 0xaf, 0x37, 0xda, 0x8b, 0x9f, 0x55, 0xe4, 0x38, 0x96, 0x4f,
];
const LEGACY_WILD_DRIVER: [u8; 32] = [
    0xe6, 0xb1, 0xb1, 0x71, 0x48, 0xe3, 0x4f, 0x8d, 0xe4, 0x78, 0xfd, 0x45, 0x02, 0xb2, 0x1f, 0xef,
    0x3e, 0xd1, 0xda, 0xe5, 0xaf, 0x6e, 0x38, 0x21, 0xdd, 0xaa, 0xe1, 0xc3, 0x68, 0x5c, 0xbf, 0xee,
];

pub(super) fn dependencies(script: &str) -> Result<Vec<Dependency<'_>>, Unkeyable> {
    let mut lines = script.lines();
    let mut result = interpreter(lines.next().ok_or_else(opaque)?)?;
    let digest = Sha256::digest(script);
    let resolves_shim = digest.as_slice() == WILD_DRIVER;
    if resolves_shim || digest.as_slice() == LEGACY_WILD_DRIVER {
        result.extend(
            ["cc", "wild", "mktemp", "ln", "rm"]
                .into_iter()
                .map(Dependency::Program),
        );
        if resolves_shim {
            // The inventory refuses `wild` when it resolves to a toolchain launcher.
            result.push(Dependency::Program("readlink"));
        }
        return Ok(result);
    }
    let mut commands = lines
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let command = commands.next().ok_or_else(opaque)?;
    if commands.next().is_some() {
        return Err(opaque());
    }
    result.extend(forwarded(command)?);
    Ok(result)
}

fn interpreter(line: &str) -> Result<Vec<Dependency<'_>>, Unkeyable> {
    let shebang = line.strip_prefix("#!").ok_or_else(opaque)?.trim();
    let fields: Vec<_> = shebang.split_ascii_whitespace().collect();
    let paths = match fields.as_slice() {
        [shell @ ("/bin/sh" | "/bin/bash" | "/usr/bin/sh" | "/usr/bin/bash")] => vec![*shell],
        [env @ ("/bin/env" | "/usr/bin/env"), shell @ ("sh" | "bash")] => vec![*env, *shell],
        _ => return Err(opaque()),
    };
    Ok(paths.into_iter().map(Dependency::Program).collect())
}

fn forwarded(line: &str) -> Result<Vec<Dependency<'_>>, Unkeyable> {
    let words: Vec<_> = line.split_ascii_whitespace().collect();
    let ["exec", program, options @ .., "\"$@\""] = words.as_slice() else {
        return Err(opaque());
    };
    let program = literal(program)?;
    if program.starts_with('-') {
        return Err(opaque());
    }
    let mut deps = vec![Dependency::Program(program)];
    let mut options = options.iter().copied();
    while let Some(option) = options.next() {
        let option = literal(option)?;
        let path = match option {
            "-B" => literal(options.next().ok_or_else(opaque)?)?,
            option if option.starts_with("-B") => &option[2..],
            _ => return Err(opaque()),
        };
        if !path.starts_with('/') {
            return Err(opaque());
        }
        deps.push(Dependency::Search(path));
    }
    Ok(deps)
}

fn literal(word: &str) -> Result<&str, Unkeyable> {
    let word = match word.as_bytes() {
        [b'\'', .., b'\''] | [b'"', .., b'"'] => &word[1..word.len() - 1],
        _ => word,
    };
    if word.is_empty()
        || !word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/._+-".contains(&byte))
    {
        return Err(opaque());
    }
    Ok(word)
}

fn opaque() -> Unkeyable {
    refusal("the Cargo linker wrapper's program or search directory cannot be proved")
}
