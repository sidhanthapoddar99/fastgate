//! A stale wakeup must obey the current config, even after a change to never.
use fastgate_lang_rust::builds::incremental::SAVE;
use fastgate_queue::{Store, builds::alarm};
use fastgate_store::Area;
use std::path::Path;

fn existing(home: &Path) -> Result<Option<Store>, String> {
    Store::existing(&Area::Queue.path(home)).map_err(|d| d.cause)
}

pub(crate) fn clear(home: &Path) -> Result<fastgate_queue::builds::Freed, String> {
    let Some(stage) = SAVE else {
        return Ok(Default::default());
    };
    let Some(store) = existing(home)? else {
        return Ok(Default::default());
    };
    fastgate_queue::builds::clear_usage(&store, u64::MAX, stage).map_err(|e| e.to_string())
}

pub(crate) fn expire(timer: bool) -> Result<(), String> {
    let Some(stage) = SAVE else { return Ok(()) };
    let home = fastgate_store::locate().map_err(|d| d.cause)?.path;
    if !alarm::due(&home, timer) {
        return Ok(());
    }
    let Some(store) = existing(&home)? else {
        return Ok(());
    };
    let config = fastgate_workspace::config::load_global(&home).map_err(|errors| {
        errors
            .into_iter()
            .next()
            .map_or_else(|| "invalid machine config".into(), |d| d.cause)
    })?;
    let ram = &config.global.ram;
    let budget = crate::commands::queue::ram_budget(ram, || {
        fastgate_queue::machine::probe().map(|m| m.memory_total)
    })?;
    if budget == fastgate_queue::builds::Budget::Configured(0) {
        fastgate_queue::builds::clear_home(&store, &home, stage).map_err(|e| e.to_string())?;
        return Ok(());
    }
    let after = ram.empty_after().map_err(|d| d.cause)?;
    alarm::expire(&store, &home, after, stage, timer).map_err(|e| e.to_string())?;
    Ok(())
}
