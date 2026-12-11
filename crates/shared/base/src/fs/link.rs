//! A symbolic link made the same way on every platform, for tests and fixtures that need one.

use std::io;
use std::path::Path;

/// Makes `link` a symbolic link to `original`. Windows makes a folder link when `original` is a
/// folder and a file link otherwise. Where Windows refuses to make links for this account, the
/// error says so, so a test that needs a link fails loudly instead of passing without one.
pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(original, link)
    }
    #[cfg(windows)]
    {
        let made = if original.is_dir() {
            std::os::windows::fs::symlink_dir(original, link)
        } else {
            std::os::windows::fs::symlink_file(original, link)
        };
        made.map_err(|why| {
            io::Error::new(
                why.kind(),
                format!(
                    "Windows refused to make the link {}; links need Developer Mode or the \
                     privilege to create symbolic links: {why}",
                    link.display()
                ),
            )
        })
    }
}
