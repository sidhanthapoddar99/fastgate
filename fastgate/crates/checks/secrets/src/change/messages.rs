//! Each message is a new file whose name cannot be a Git path.

use super::files;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};

pub(super) const PREFIX: &str = "../commit-message/";

pub(super) fn write(
    input: impl Read,
    out: &mut impl Write,
    commits: &mut HashMap<String, usize>,
) -> io::Result<()> {
    let mut input = BufReader::new(input);
    let mut message = Vec::new();
    loop {
        let mut id = Vec::new();
        if input.by_ref().take(66).read_until(0, &mut id)? == 0 {
            return Ok(());
        }
        if id.pop() != Some(0)
            || !matches!(id.len(), 40 | 64)
            || !id.iter().all(u8::is_ascii_hexdigit)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let id = String::from_utf8(id).map_err(|_| io::ErrorKind::InvalidData)?;
        message.clear();
        input.by_ref().take(64 << 20).read_until(0, &mut message)?;
        if message.pop() != Some(0) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Git lists descendants before ancestors. Betterleaks can answer out of order.
        let order = commits.len();
        files::added(out, &format!("{PREFIX}{id}"), &message)?;
        commits.insert(id, order);
    }
}
