//! The two ways a path list is written: a TOML list holds globs, and `.fastignore` and
//! the old settings files hold `.gitignore` lines.

use crate::config::load::pattern;

/// What a path names on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::config) enum OnDisk {
    File,
    Folder,
    Nothing,
}

/// The globs of a line of an old settings file. A line may name a file or a folder, which takes two
/// globs; when the disk says which one it is, the other matches nothing and is left out.
pub(super) fn globs(line: &str, on_disk: &dyn Fn(&str) -> OnDisk) -> Result<Vec<String>, String> {
    let mut globs = pattern::globs(line)?.ok_or("the line names nothing")?;
    if let [own, _] = globs.as_slice() {
        let path = own.strip_prefix('!').unwrap_or(own);
        if !path.contains(['*', '?', '[']) {
            match on_disk(path) {
                OnDisk::File => globs.truncate(1),
                OnDisk::Folder => drop(globs.remove(0)),
                OnDisk::Nothing => {}
            }
        }
    }
    Ok(globs)
}

/// The ignore lines that leave out what a glob does. A glob names files; a line also takes
/// everything below a folder of that name.
pub(in crate::config::migrate) fn lines(glob: &str) -> Result<Vec<String>, String> {
    braces(glob)?.iter().map(|glob| line(glob)).collect()
}

fn line(glob: &str) -> Result<String, String> {
    if glob.split('/').any(|part| part == "..") {
        return Err(format!("`{glob}` leaves the project"));
    }
    if glob.ends_with(' ') || glob.contains(['\n', '\r']) {
        return Err(format!("`{glob}` cannot be one line of an ignore file"));
    }
    if glob == "**" {
        return Ok(glob.to_owned());
    }
    let (body, folder) = match glob.strip_suffix("/**") {
        Some(body) => (body, "/"),
        None => (glob, ""),
    };
    let anywhere = body.strip_prefix("**/");
    Ok(match anywhere {
        Some(name) if !name.contains('/') => {
            let sign = if name.starts_with(['#', '!']) {
                "\\"
            } else {
                ""
            };
            format!("{sign}{name}{folder}")
        }
        Some(_) => format!("{body}{folder}"),
        None => format!("/{body}{folder}"),
    })
}

/// The globs without braces that match what `glob` matches: an ignore line has no braces.
fn braces(glob: &str) -> Result<Vec<String>, String> {
    let Some(open) = glob.find('{') else {
        return match glob.contains('}') {
            true => Err(format!("`{glob}` has a `}}` that closes nothing")),
            false => Ok(vec![glob.to_owned()]),
        };
    };
    if glob.contains(['\\', '[']) {
        return Err(format!(
            "`{glob}` mixes braces with `[` or `\\`; write one glob per name first"
        ));
    }
    let (mut depth, mut start, mut parts, mut end) = (0, open + 1, Vec::new(), None);
    for (at, c) in glob[open..].char_indices().map(|(at, c)| (open + at, c)) {
        match c {
            '{' => depth += 1,
            ',' if depth == 1 => {
                parts.push(&glob[start..at]);
                start = at + 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    parts.push(&glob[start..at]);
                    end = Some(at + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end.ok_or_else(|| format!("`{glob}` has a `{{` that nothing closes"))?;
    let mut out = Vec::new();
    for part in parts {
        out.extend(braces(&format!("{}{part}{}", &glob[..open], &glob[end..]))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{OnDisk, globs, lines};

    #[test]
    fn a_glob_becomes_the_line_that_leaves_out_the_same() {
        let of = |glob: &str| lines(glob).expect("a line");
        assert_eq!(of("**/AGENTS.md"), ["AGENTS.md"]);
        assert_eq!(of("*.md"), ["/*.md"]);
        assert_eq!(of("docker/**/*.md"), ["/docker/**/*.md"]);
        assert_eq!(of("docs/**"), ["/docs/"]);
        assert_eq!(of("**/out/**"), ["out/"]);
        assert_eq!(of("**/a/b"), ["**/a/b"]);
        assert_eq!(of("**"), ["**"]);
        assert_eq!(of("**/#x"), ["\\#x"]);
        assert_eq!(of("{a,b/{c,d}}/**"), ["/a/", "/b/c/", "/b/d/"]);
        assert!(lines("{a,[b]}").is_err() && lines("a}").is_err() && lines("{a").is_err());
    }

    #[test]
    fn the_disk_says_whether_a_line_names_a_file_or_a_folder() {
        let on_disk = |path: &str| match path {
            "src" => OnDisk::Folder,
            "Cargo.toml" => OnDisk::File,
            _ => OnDisk::Nothing,
        };
        let of = |line: &str| globs(line, &on_disk).expect("globs");
        assert_eq!(of("/src"), ["src/**"]);
        assert_eq!(of("/src/"), ["src/**"]);
        assert_eq!(of("!/Cargo.toml"), ["!Cargo.toml"]);
        assert_eq!(of("/new"), ["new", "new/**"]);
        assert_eq!(of("*.snap"), ["**/*.snap", "**/*.snap/**"]);
    }
}
