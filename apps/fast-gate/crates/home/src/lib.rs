//! Owns the `~/.fastgate` home folder: its layout, its `VERSION`, atomic writes and the SQLite store.

#[cfg(test)]
mod tests {
    #[test]
    fn package_name_is_wired() {
        assert_eq!(env!("CARGO_PKG_NAME"), "fast-gate-home");
    }
}
