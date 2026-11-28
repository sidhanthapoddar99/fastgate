//! One error type for every crate: a stable code, the cause, the location, the next command and the exit class.

#[cfg(test)]
mod tests {
    #[test]
    fn package_name_is_wired() {
        assert_eq!(env!("CARGO_PKG_NAME"), "fast-gate-diag");
    }
}
