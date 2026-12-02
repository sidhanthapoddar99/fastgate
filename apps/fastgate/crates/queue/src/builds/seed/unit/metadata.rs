use super::{METADATA, Paths, Unit, files};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::io;

const GENERATED: u64 = 32 << 20;

impl Paths<'_> {
    fn check(&self, bytes: &[u8]) -> io::Result<()> {
        if contains(bytes, self.donor.as_bytes()) || contains(bytes, self.checkout.as_bytes()) {
            return Err(Errno::OPNOTSUPP.into());
        }
        Ok(())
    }
}

fn contains(bytes: &[u8], pattern: &[u8]) -> bool {
    bytes
        .windows(pattern.len())
        .any(|candidate| candidate == pattern)
}

impl Unit<'_> {
    pub(super) fn translated(
        &self,
        src: &OwnedFd,
        section: &str,
        name: &str,
    ) -> io::Result<Option<Vec<u8>>> {
        let paths = self.package.paths;
        let script = self.script_dependencies().is_some();
        if script && section == "out" {
            let bytes = files::read(src, name, GENERATED)?;
            paths.check(&bytes)?;
            return Ok(Some(bytes));
        }
        if script && section == "run" && matches!(name, "root-output" | "stdout") {
            return self.script_record(src, name).map(Some);
        }
        if section == "out" && name.ends_with(".d") {
            let text =
                String::from_utf8(files::read(src, name, METADATA)?).map_err(io::Error::other)?;
            let relocated = self.dep_info(&text)?;
            return Ok(Some(relocated.into_bytes()));
        }
        if section == "fingerprint" && (name.ends_with(".json") || name.starts_with("dep-")) {
            let bytes = files::read(src, name, METADATA)?;
            paths.check(&bytes)?;
            return Ok(Some(bytes));
        }
        Ok(None)
    }

    fn dep_info(&self, text: &str) -> io::Result<String> {
        let paths = self.package.paths;
        let prefix = format!("{}/{}/", paths.donor, self.relative);
        let replacement = format!("{}/{}/", paths.receiver, self.relative);
        let mut result = String::new();
        for line in text.split_inclusive('\n') {
            // Only a rule's output filename can move. Inputs and env-dep records
            // can name paths that rustc embedded in the archive.
            if let Some(rule) = line.strip_prefix(&prefix).filter(|rule| output_rule(rule)) {
                paths.check(rule.as_bytes())?;
                result.push_str(&replacement);
                result.push_str(rule);
            } else {
                paths.check(line.as_bytes())?;
                result.push_str(line);
            }
        }
        Ok(result)
    }

    fn script_record(&self, src: &OwnedFd, name: &str) -> io::Result<Vec<u8>> {
        let paths = self.package.paths;
        let old_out = format!("{}/{}", paths.donor, self.relative);
        let new_out = format!("{}/{}", paths.receiver, self.relative);
        let root = files::read(src, "root-output", METADATA)?;
        if root != old_out.as_bytes() {
            return Err(Errno::OPNOTSUPP.into());
        }
        if name == "root-output" {
            return Ok(new_out.into_bytes());
        }
        let text =
            String::from_utf8(files::read(src, name, METADATA)?).map_err(io::Error::other)?;
        for line in text.lines().filter(|line| embedded_directive(line)) {
            paths.check(line.as_bytes())?;
        }
        paths.check(text.replace(&old_out, "").as_bytes())?;
        Ok(text.replace(&old_out, &new_out).into_bytes())
    }
}

fn output_rule(rule: &str) -> bool {
    rule.split_once(':').is_some_and(|(name, _)| {
        !name.is_empty() && !name.contains(|c: char| c.is_whitespace() || matches!(c, '/' | '\\'))
    })
}

fn embedded_directive(line: &str) -> bool {
    let line = line.trim();
    line.strip_prefix("cargo::")
        .or_else(|| line.strip_prefix("cargo:"))
        .and_then(|line| line.split_once('='))
        .is_some_and(|(key, _)| {
            matches!(
                key,
                "rustc-env" | "rustc-link-arg" | "rustc-cdylib-link-arg"
            ) || key.starts_with("rustc-link-arg-")
        })
}
