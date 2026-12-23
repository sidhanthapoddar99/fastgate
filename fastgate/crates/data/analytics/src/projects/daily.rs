//! The day on which old temporary projects were last looked for. It is the store's day, by which it
//! drops what is older than it keeps, so the two happen on the first runs of the same day.

use super::unread;
use crate::{Reader, Store};

const KEY: &str = "projects_looked_for";
const TODAY: &str = "date('now', 'localtime')";

/// Whether they were looked for today.
pub fn looked_today(reader: &Reader) -> fastgate_diag::Result<bool> {
    let sql = format!("SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1 AND value = {TODAY})");
    let conn = reader.connection();
    let read = conn.query_row(&sql, [KEY], |row| row.get(0));
    read.map_err(|e| unread(&e))
}

/// Notes that every one of them was dealt with today.
pub fn note_look(store: &mut Store) -> fastgate_diag::Result<()> {
    let sql = format!("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, {TODAY})");
    store.batch(|tx| tx.execute(&sql, [KEY]).map(drop))
}
