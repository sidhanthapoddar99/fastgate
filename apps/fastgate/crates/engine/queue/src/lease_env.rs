/// The variable that names the lease a process runs under, so a fastgate started inside it
/// takes no second share of the machine.
pub const LEASE_ENV: &str = "FASTGATE_LEASE";

/// The variable that lists the lease's slots, as `name=count` joined by `,`.
pub const SLOTS_ENV: &str = "FASTGATE_LEASE_SLOTS";

/// The variable that gives the lease's threads.
pub const THREADS_ENV: &str = "FASTGATE_LEASE_THREADS";

/// The variable that gives the lease's memory in bytes.
pub const MEMORY_ENV: &str = "FASTGATE_LEASE_MEMORY";

/// Build-tool variables supplied with the verified width unless a command config overrides one.
pub const TOOL_WIDTH_ENV_NAMES: [&str; 4] = [
    "CARGO_BUILD_JOBS",
    "RUST_TEST_THREADS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "CTEST_PARALLEL_LEVEL",
];

/// Every variable supplied by a verified lease. The slots binding is optional.
pub const LEASE_ENV_NAMES: [&str; 8] = {
    let [cargo, rust, cmake, ctest] = TOOL_WIDTH_ENV_NAMES;
    [
        LEASE_ENV,
        THREADS_ENV,
        MEMORY_ENV,
        cargo,
        rust,
        cmake,
        ctest,
        SLOTS_ENV,
    ]
};

/// Environment common to a verified lease, with its sorted, already charged slots.
pub(crate) fn bindings<'a>(
    run: &crate::RunId,
    threads: u32,
    memory: u64,
    slots: impl IntoIterator<Item = (&'a str, u32)>,
) -> Vec<(String, String)> {
    let slots = slots
        .into_iter()
        .map(|(name, count)| format!("{name}={count}"))
        .collect::<Vec<_>>()
        .join(",");
    let width = threads.to_string();
    LEASE_ENV_NAMES
        .into_iter()
        .filter_map(|name| {
            let value = match name {
                LEASE_ENV => run.to_string(),
                MEMORY_ENV => memory.to_string(),
                SLOTS_ENV if slots.is_empty() => return None,
                SLOTS_ENV => slots.clone(),
                _ => width.clone(),
            };
            Some((name.to_owned(), value))
        })
        .collect()
}
