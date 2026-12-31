//! A stale wakeup must obey the current config, even after a change to never.
use fastgate_lang_rust::builds::incremental::SAVE;
use fastgate_queue::{Store, builds::alarm};
use fastgate_store::Area;
use std::path::Path;

fn existing(home: &Path) -> Result<Option<Store>, String> {
    Store::existing(&Area::Queue.path(home)).map_err(|d| d.cause)
}

pub(crate) fn clear(home: &Path) -> Result<u64, String> {
    let Some(stage) = SAVE else { return Ok(0) };
    let Some(store) = existing(home)? else {
        return Ok(0);
    };
    fastgate_queue::builds::clear_idle(&store, u64::MAX, stage).map_err(|e| e.to_string())
}

pub(crate) fn expire(timer: bool) -> Result<(), String> {
    let Some(stage) = SAVE else { return Ok(()) };
    let home = fastgate_store::locate().map_err(|d| d.cause)?.path;
    if !timer && !alarm::due(&home) {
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
    let after = config.global.ram.empty_after().map_err(|d| d.cause)?;
    alarm::expire(&store, &home, after, stage, timer).map_err(|e| e.to_string())?;
    Ok(())
}
