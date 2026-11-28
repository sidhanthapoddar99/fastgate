//! Reads changed paths, merge bases and blob IDs from git.

#[cfg(test)]
mod tests {
    #[test]
    fn package_name_is_wired() {
        assert_eq!(env!("CARGO_PKG_NAME"), "fast-gate-git");
    }
}
