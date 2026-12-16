//! Which release to install: the newest with a file for this system, or the one a person names.

use crate::fetch::{self, Newest};
use crate::source::{Source, archive};
use fastgate_base::version::parse_semver;
use fastgate_diag::{Diagnostic, codes::cli as code};
use serde::Deserialize;

/// One release with a file for this system, checked against its SHA256SUMS when it is installed.
#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    /// A newer release that has no file for this system.
    pub passed_over: Option<String>,
    /// The address of this system's file.
    pub(crate) url: String,
    /// The file's name, which says how it is packed.
    pub(crate) archive: String,
    /// The SHA-256 the release names for it.
    pub(crate) sum: [u8; 32],
}

/// One release in GitHub's list.
#[derive(Deserialize)]
struct Listed {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

impl Source {
    /// The newest release with a file for this system.
    pub fn newest(&self) -> fastgate_diag::Result<Release> {
        let archive = this_archive()?;
        let mut ask = fetch::ask_newest(self);
        // A call that fails here is followed by the list, which tries again and says why.
        let said = fastgate_base::launch::output(&mut ask).map(|done| done.stdout);
        let said = said.unwrap_or_default();
        let newest = fetch::read_newest(&String::from_utf8_lossy(&said));
        match version_of(&newest, &archive) {
            Some((version, sum)) => Ok(self.release(version, archive, sum)),
            None => self.walk_back(archive),
        }
    }

    /// The release of this version.
    pub fn named(&self, version: &str) -> fastgate_diag::Result<Release> {
        let version = version.strip_prefix('v').unwrap_or(version);
        if parse_semver(version).is_none() {
            let cause = format!("`{version}` is not a version such as 0.3.2");
            return Err(no_release(cause));
        }
        let archive = this_archive()?;
        let Some(sums) = self.sums(version)? else {
            let cause = format!(
                "there is no release {version} with a SHA256SUMS at {}",
                self.base
            );
            return Err(no_release(cause));
        };
        match sum_in(&sums, &archive) {
            Some(sum) => Ok(self.release(version.to_owned(), archive, sum)),
            None => Err(no_release(format!(
                "fastgate {version} has no file for this system ({archive})"
            ))),
        }
    }

    /// The highest release whose SHA256SUMS names this system's file. One with no SHA256SUMS cannot
    /// be checked, so it does not count.
    fn walk_back(&self, archive: String) -> fastgate_diag::Result<Release> {
        let list = fetch::list(self)?.unwrap_or_else(|| "[]".to_owned());
        let mut newest = None;
        let listed = versions(&list).map_err(|e| fetch::unreadable(&self.list, &e.to_string()))?;
        for version in listed {
            let Some(sums) = self.sums(&version)? else {
                continue;
            };
            let newest = newest.get_or_insert_with(|| version.clone());
            if let Some(sum) = sum_in(&sums, &archive) {
                let passed_over = (*newest != version).then(|| newest.clone());
                return Ok(Release {
                    passed_over,
                    ..self.release(version, archive, sum)
                });
            }
        }
        Err(no_release(match newest {
            None => format!("{} lists no release of fastgate", self.list),
            Some(_) => format!("no release of fastgate has a file for this system ({archive})"),
        }))
    }

    fn sums(&self, version: &str) -> fastgate_diag::Result<Option<String>> {
        fetch::text(self, &format!("{}/SHA256SUMS", self.folder(version)))
    }

    fn release(&self, version: String, archive: String, sum: [u8; 32]) -> Release {
        Release {
            url: format!("{}/{archive}", self.folder(&version)),
            version,
            passed_over: None,
            archive,
            sum,
        }
    }
}

/// The version the newest release's page led to, and the sum of this system's file in it.
pub(crate) fn version_of(newest: &Newest, archive: &str) -> Option<(String, [u8; 32])> {
    let (_, version) = newest.led_to.as_deref()?.rsplit_once("/tag/v")?;
    parse_semver(version)?;
    let sum = sum_in(newest.sums.as_deref()?, archive)?;
    Some((version.to_owned(), sum))
}

/// Whether `version` is above `have`. A version that does not read is never newer.
pub fn newer(version: &str, have: &str) -> bool {
    match (parse_semver(version), parse_semver(have)) {
        (Some(version), Some(have)) => version > have,
        _ => false,
    }
}

/// The SHA-256 a SHA256SUMS file names for `archive`.
fn sum_in(sums: &str, archive: &str) -> Option<[u8; 32]> {
    sums.lines().find_map(|line| {
        let (sum, name) = line.split_once(char::is_whitespace)?;
        let name = name.trim();
        let same = name == archive || name.strip_prefix('*') == Some(archive);
        same.then(|| fastgate_base::hex::decode32(sum)).flatten()
    })
}

/// The versions of a list of releases, the highest first. A draft, a prerelease and a tag with a
/// suffix are tries, not releases.
fn versions(list: &str) -> serde_json::Result<Vec<String>> {
    let listed: Vec<Listed> = serde_json::from_str(list)?;
    let mut versions: Vec<_> = listed
        .into_iter()
        .filter(|one| !one.draft && !one.prerelease)
        .filter_map(|one| {
            let version = one.tag_name.strip_prefix('v')?.to_owned();
            Some((parse_semver(&version)?, version))
        })
        .collect();
    versions.sort();
    versions.dedup();
    Ok(versions.into_iter().rev().map(|(_, text)| text).collect())
}

fn this_archive() -> fastgate_diag::Result<String> {
    archive().ok_or_else(|| {
        no_release(format!(
            "no release is built for this system ({} {})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    })
}

fn no_release(cause: String) -> Box<Diagnostic> {
    Diagnostic::error(&code::UPDATE_NO_RELEASE, cause).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_newer_by_its_numbers_and_one_that_does_not_read_never_is() {
        assert!(newer("0.10.0", "0.9.9"));
        assert!(!newer("0.3.1", "0.3.1"));
        assert!(!newer("0.3.0", "0.3.1"));
        assert!(!newer("next", "0.3.1"));
        assert!(!newer("0.3.2", "unknown"));
    }

    #[test]
    fn a_list_gives_its_releases_the_highest_first() {
        let list = r#"[
            {"tag_name": "v0.9.0", "draft": false, "prerelease": false},
            {"tag_name": "v0.10.0", "body": "a } in { words"},
            {"tag_name": "v0.12.0", "draft": true},
            {"tag_name": "v0.11.0", "prerelease": true},
            {"tag_name": "v0.11.1-rc1"},
            {"tag_name": "nightly"}
        ]"#;
        assert_eq!(versions(list).expect("a list"), ["0.10.0", "0.9.0"]);
        assert!(versions("<html>").is_err(), "a page is not a list");
    }

    #[test]
    fn a_sum_is_found_by_the_whole_name_of_its_file() {
        let sum = "ab".repeat(32);
        let sums = format!("{sum}  other-x.tar.gz\n{sum} *x.tar.gz\nzz  y.tar.gz\n");
        assert_eq!(sum_in(&sums, "x.tar.gz"), Some([0xab; 32]));
        assert_eq!(sum_in(&sums, "y.tar.gz"), None, "not a sum");
        assert_eq!(sum_in(&sums, "tar.gz"), None);
    }
}

#[cfg(all(test, unix))]
mod source_tests {
    use super::*;
    use crate::testing::{Releases, serve};

    #[test]
    fn the_page_s_redirect_names_the_newest_release() {
        let releases = Releases::new();
        releases.add("0.3.2");
        releases.latest("0.3.2");
        let source = serve(&releases, "0.3.2");
        let found = source.newest().expect("the newest");
        assert_eq!(found.version, "0.3.2");
        assert_eq!(found.passed_over, None);
        assert!(found.url.contains("/download/v0.3.2/"), "{}", found.url);
    }

    #[test]
    fn a_folder_with_no_redirect_is_walked_back_past_a_release_without_this_system() {
        let releases = Releases::new();
        releases.add("0.3.0");
        releases.add("0.3.1");
        releases.add_without_this_system("0.3.2");
        releases.list(&["0.3.0", "0.3.2", "0.3.1", "0.3.3"]);
        let found = releases.source().newest().expect("one with a file");
        assert_eq!(found.version, "0.3.1");
        assert_eq!(found.passed_over.as_deref(), Some("0.3.2"));
    }

    #[test]
    fn a_version_that_is_not_there_is_no_release() {
        let releases = Releases::new();
        releases.add("0.3.1");
        let source = releases.source();
        assert_eq!(source.named("v0.3.1").expect("there").version, "0.3.1");
        for missing in ["0.3.9", "latest"] {
            let error = source.named(missing).expect_err("not there");
            assert_eq!(error.code.id, code::UPDATE_NO_RELEASE.id, "{error}");
        }
        let error = source.newest().expect_err("no list");
        assert_eq!(error.code.id, code::UPDATE_NO_RELEASE.id, "{error}");
    }
}
