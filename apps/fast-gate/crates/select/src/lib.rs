//! Pure selection: the rule model, the path matcher, and the targets a change selects, each with its reason.

#[cfg(test)]
mod tests {
    #[test]
    fn package_name_is_wired() {
        assert_eq!(env!("CARGO_PKG_NAME"), "fast-gate-select");
    }
}
