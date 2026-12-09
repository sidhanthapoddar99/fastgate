use fastgate_base::env;

/// Environment common to a verified lease, with its sorted, already charged slots.
pub(crate) fn bindings<'a>(
    run: &fastgate_base::RunId,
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
    env::LEASE_ENV_NAMES
        .into_iter()
        .filter_map(|name| {
            let value = match name {
                env::LEASE_ENV => run.to_string(),
                env::MEMORY_ENV => memory.to_string(),
                env::SLOTS_ENV if slots.is_empty() => return None,
                env::SLOTS_ENV => slots.clone(),
                _ => width.clone(),
            };
            Some((name.to_owned(), value))
        })
        .collect()
}
