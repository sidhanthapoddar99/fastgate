//! Where the releases are, and the name of this system's file in each.

use fastgate_base::env::RELEASES_ENV;

const GITHUB: &str = "https://github.com/sidhanthapoddar99/fastgate/releases";
const GITHUB_LIST: &str =
    "https://api.github.com/repos/sidhanthapoddar99/fastgate/releases?per_page=100";

/// Whether an update puts the new program in place itself. Not on Windows, because its own way, the
/// running program put aside first, has not been tried on a real Windows yet.
pub const SELF_INSTALLS: bool = cfg!(not(windows));

/// Where a person gets a release by hand.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Download {
    /// The release's page.
    pub page: String,
    /// The name of this system's file on it.
    pub file: String,
}

/// Where the releases are: GitHub, or a folder or server laid out as GitHub's releases.
#[derive(Debug, Clone)]
pub struct Source {
    /// Holds `latest` and `download/v<version>/`.
    pub(crate) base: String,
    /// The list of every release, as GitHub's API gives it.
    pub(crate) list: String,
    /// It is GitHub, which is read over https alone.
    pub(crate) github: bool,
}

impl Source {
    /// The folder or address `FASTGATE_RELEASES` names, else GitHub for a release build. A
    /// development build has none, so it never asks the network by itself.
    pub fn of_this_process(release_build: bool) -> Option<Self> {
        let named = std::env::var(RELEASES_ENV).ok();
        match named.filter(|place| !place.trim().is_empty()) {
            Some(place) => Some(Self::at(&place)),
            None => release_build.then(|| Self {
                base: GITHUB.to_owned(),
                list: GITHUB_LIST.to_owned(),
                github: true,
            }),
        }
    }

    /// A place laid out as GitHub's releases, with the list of them in `list.json`.
    pub(crate) fn at(place: &str) -> Self {
        let place = place.trim().trim_end_matches(['/', '\\']);
        let base = match place.contains("://") {
            true => place.to_owned(),
            false => file_url(place),
        };
        Self {
            list: format!("{base}/list.json"),
            base,
            github: false,
        }
    }

    /// The page of a release and this system's file on it. `None` on a system no release is built
    /// for.
    pub fn by_hand(&self, version: &str) -> Option<Download> {
        let page = format!("{}/tag/v{version}", self.base);
        archive().map(|file| Download { page, file })
    }

    /// The folder of one release's files.
    pub(crate) fn folder(&self, version: &str) -> String {
        format!("{}/download/v{version}", self.base)
    }
}

/// A folder's path as an address `curl` takes.
fn file_url(path: &str) -> String {
    let mut url = String::from("file://");
    let path = path.replace('\\', "/");
    if !path.starts_with('/') {
        url.push('/');
    }
    for byte in path.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b':' | b'.' | b'_' | b'-' | b'~' => {
                url.push(char::from(byte));
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// The name of this system's file in a release, by the target this build runs on. `None` on a
/// system no release is built for, such as a Linux with musl.
pub(crate) fn archive() -> Option<String> {
    let arch = match std::env::consts::ARCH {
        arch @ ("x86_64" | "aarch64") => arch,
        _ => return None,
    };
    let rest = match std::env::consts::OS {
        "linux" if cfg!(target_env = "gnu") => "unknown-linux-gnu.tar.gz",
        "macos" => "apple-darwin.tar.gz",
        "windows" => "pc-windows-msvc.zip",
        _ => return None,
    };
    Some(format!("fastgate-{arch}-{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_taken_by_hand_names_its_page_and_this_systems_file() {
        let source = Source::at("https://h/releases");
        let Some(download) = source.by_hand("0.3.2") else {
            return assert_eq!(archive(), None);
        };
        assert_eq!(download.page, "https://h/releases/tag/v0.3.2");
        assert_eq!(Some(download.file), archive());
    }

    #[test]
    fn a_folder_becomes_an_address_and_an_address_stays() {
        assert_eq!(Source::at("/a b/c%/").base, "file:///a%20b/c%25");
        assert_eq!(Source::at("C:\\r\\x").base, "file:///C:/r/x");
        let server = Source::at("http://127.0.0.1:9/releases/");
        assert_eq!(server.list, "http://127.0.0.1:9/releases/list.json");
        assert_eq!(
            server.folder("0.3.2"),
            "http://127.0.0.1:9/releases/download/v0.3.2"
        );
    }
}
