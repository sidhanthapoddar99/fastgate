//! Reads project and global config into the typed model, with precedence and the source of every value.

#[cfg(test)]
mod tests {
    #[test]
    fn package_name_is_wired() {
        assert_eq!(env!("CARGO_PKG_NAME"), "fast-gate-config");
    }
}
