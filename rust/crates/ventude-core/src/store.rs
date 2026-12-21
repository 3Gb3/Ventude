//! Um único SQLite para tudo: ajustes, atalhos, fixados, histórico, agenda, tarefas, cache e
//! segredos. O esquema é o mesmo da versão em Python (`src/ventude/core/store.py`): as duas versões
//! abrem o mesmo `ventude.db` sem migração.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::secrets;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS shortcuts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    label TEXT NOT NULL,
    target TEXT NOT NULL UNIQUE,
    position INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL, day TEXT NOT NULL, start TEXT, end TEXT, notes TEXT DEFAULT '');
CREATE TABLE IF NOT EXISTS lists (
    id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS list_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    list_id INTEGER NOT NULL,
    text TEXT NOT NULL,
    done INTEGER NOT NULL DEFAULT 0,
    position INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS cache (key TEXT PRIMARY KEY, value TEXT NOT NULL, expires REAL NOT NULL);
CREATE TABLE IF NOT EXISTS secrets (name TEXT PRIMARY KEY, blob BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS usage_samples (
    provider TEXT NOT NULL, key TEXT NOT NULL, ts REAL NOT NULL, used REAL NOT NULL);
CREATE INDEX IF NOT EXISTS usage_samples_idx ON usage_samples(provider, key, ts);
CREATE TABLE IF NOT EXISTS shelf_pins (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL, value TEXT NOT NULL UNIQUE, name TEXT NOT NULL, added REAL NOT NULL);
CREATE TABLE IF NOT EXISTS pins (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    place TEXT NOT NULL,
    kind TEXT NOT NULL,
    label TEXT NOT NULL,
    target TEXT NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    UNIQUE(place, target));
CREATE TABLE IF NOT EXISTS launches (
    target TEXT PRIMARY KEY, kind TEXT NOT NULL, label TEXT NOT NULL, ts REAL NOT NULL,
    count INTEGER NOT NULL DEFAULT 1);
"#;

/// Lugares dos fixados. `explorer` é novo (pastas fixadas no Explorador do Ventude); a versão em
/// Python só lê `taskbar` e `start`, então ignora as linhas dele.
pub const PIN_PLACES: [&str; 3] = ["taskbar", "start", "explorer"];
pub const MAX_LAUNCHES: i64 = 60;

pub type Result<T> = rusqlite::Result<T>;

#[derive(Debug, Clone, PartialEq)]
pub struct Shortcut {
    pub id: i64,
    pub kind: String,
    pub label: String,
    pub target: String,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pin {
    pub id: i64,
    pub place: String,
    pub kind: String,
    pub label: String,
    pub target: String,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub target: String,
    pub kind: String,
    pub label: String,
    pub ts: f64,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: i64,
    pub title: String,
    pub day: NaiveDate,
    pub start: Option<NaiveTime>,
    pub end: Option<NaiveTime>,
    pub notes: String,
}

impl Event {
    pub fn when(&self) -> String {
        match (self.start, self.end) {
            (Some(s), Some(e)) => format!("{}–{}", s.format("%H:%M"), e.format("%H:%M")),
            (Some(s), None) => s.format("%H:%M").to_string(),
            _ => "Dia todo".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskList {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskItem {
    pub id: i64,
    pub list_id: i64,
    pub text: String,
    pub done: bool,
    pub position: i64,
}

pub fn now_ts() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub struct Store {
    path: PathBuf,
    db: Mutex<Connection>,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let db = Connection::open(&path)?;
        // As duas versões podem ficar abertas juntas durante a transição.
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(SCHEMA)?;
        let store = Self { path, db: Mutex::new(db) };
        if store.lists()?.is_empty() {
            store.add_list("Geral")?;
        }
        Ok(store)
    }

    /// O banco de sempre (`%APPDATA%\Ventude\ventude.db`).
    pub fn open_default() -> Result<Self> {
        Self::open(crate::paths::database())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn exec(&self, sql: &str, args: impl rusqlite::Params) -> Result<usize> {
        self.db.lock().execute(sql, args)
    }

    // ---------- meta ----------
    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.db
            .lock()
            .query_row("SELECT value FROM meta WHERE key=?", [key], |r| r.get::<_, Option<String>>(0))
            .optional()
            .map(Option::flatten)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.exec(
            "INSERT INTO meta(key, value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )
        .map(drop)
    }

    // ---------- ajustes (chave -> JSON) ----------
    pub fn settings(&self) -> Result<BTreeMap<String, Value>> {
        let db = self.db.lock();
        let mut stmt = db.prepare("SELECT key, value FROM settings")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (key, raw) = row?;
            if let Ok(value) = serde_json::from_str(&raw) {
                out.insert(key, value);
            }
        }
        Ok(out)
    }

    pub fn setting(&self, key: &str) -> Result<Option<Value>> {
        let raw: Option<String> = self
            .db
            .lock()
            .query_row("SELECT value FROM settings WHERE key=?", [key], |r| r.get(0))
            .optional()?;
        Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
    }

    pub fn set_setting(&self, key: &str, value: &Value) -> Result<()> {
        self.exec(
            "INSERT INTO settings(key, value) VALUES(?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value.to_string()],
        )
        .map(drop)
    }

    pub fn save_settings(&self, values: &BTreeMap<String, Value>) -> Result<()> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        for (key, value) in values {
            tx.execute(
                "INSERT INTO settings(key, value) VALUES(?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value.to_string()],
            )?;
        }
        tx.commit()
    }

    // ---------- cache ----------
    pub fn cache_get(&self, key: &str, allow_expired: bool) -> Result<Option<Value>> {
        let row: Option<(String, f64)> = self
            .db
            .lock()
            .query_row("SELECT value, expires FROM cache WHERE key=?", [key], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row.and_then(|(value, expires)| {
            if expires < now_ts() && !allow_expired { None } else { serde_json::from_str(&value).ok() }
        }))
    }

    pub fn cache_set(&self, key: &str, value: &Value, ttl: f64) -> Result<()> {
        self.exec(
            "INSERT INTO cache(key, value, expires) VALUES(?,?,?) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, expires=excluded.expires",
            params![key, value.to_string(), now_ts() + ttl],
        )
        .map(drop)
    }

    pub fn cache_clear(&self, prefix: &str) -> Result<()> {
        self.exec("DELETE FROM cache WHERE key LIKE ?", [format!("{prefix}%")]).map(drop)
    }

    // ---------- histórico de uso das IAs ----------
    pub fn add_sample(&self, provider: &str, key: &str, ts: f64, used: f64) -> Result<()> {
        self.exec(
            "INSERT INTO usage_samples(provider, key, ts, used) VALUES(?,?,?,?)",
            params![provider, key, ts, used],
        )
        .map(drop)
    }

    pub fn samples(&self, provider: &str, key: &str, since: f64) -> Result<Vec<(f64, f64)>> {
        let db = self.db.lock();
        let mut stmt = db.prepare(
            "SELECT ts, used FROM usage_samples WHERE provider=? AND key=? AND ts>=? ORDER BY ts",
        )?;
        let rows = stmt.query_map(params![provider, key, since], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    pub fn prune_samples(&self, before: f64) -> Result<()> {
        self.exec("DELETE FROM usage_samples WHERE ts<?", [before]).map(drop)
    }

    // ---------- Estante ----------
    pub fn shelf_pins(&self) -> Result<Vec<(String, String, String, f64)>> {
        let db = self.db.lock();
        let mut stmt = db.prepare("SELECT kind, value, name, added FROM shelf_pins ORDER BY added DESC")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect()
    }

    pub fn add_shelf_pin(&self, kind: &str, value: &str, name: &str, added: f64) -> Result<()> {
        self.exec(
            "INSERT INTO shelf_pins(kind, value, name, added) VALUES(?,?,?,?) \
             ON CONFLICT(value) DO UPDATE SET kind=excluded.kind, name=excluded.name",
            params![kind, value, name, added],
        )
        .map(drop)
    }

    pub fn remove_shelf_pin(&self, value: &str) -> Result<()> {
        self.exec("DELETE FROM shelf_pins WHERE value=?", [value]).map(drop)
    }

    // ---------- segredos ----------
    pub fn secret(&self, name: &str) -> Result<String> {
        let blob: Option<Vec<u8>> = self
            .db
            .lock()
            .query_row("SELECT blob FROM secrets WHERE name=?", [name], |r| r.get(0))
            .optional()?;
        Ok(blob.and_then(|b| secrets::unprotect(&b).ok()).unwrap_or_default())
    }

    pub fn set_secret(&self, name: &str, value: &str) -> Result<()> {
        let value = value.trim();
        if value.is_empty() {
            return self.exec("DELETE FROM secrets WHERE name=?", [name]).map(drop);
        }
        self.exec(
            "INSERT INTO secrets(name, blob) VALUES(?,?) ON CONFLICT(name) DO UPDATE SET blob=excluded.blob",
            params![name, secrets::protect(value)],
        )
        .map(drop)
    }

    // ---------- atalhos ----------
    pub fn shortcuts(&self) -> Result<Vec<Shortcut>> {
        let db = self.db.lock();
        let mut stmt =
            db.prepare("SELECT id, kind, label, target, position FROM shortcuts ORDER BY position, id")?;
        let rows = stmt.query_map([], |r| {
            Ok(Shortcut { id: r.get(0)?, kind: r.get(1)?, label: r.get(2)?, target: r.get(3)?, position: r.get(4)? })
        })?;
        rows.collect()
    }

    pub fn add_shortcut(&self, kind: &str, label: &str, target: &str) -> Result<Option<Shortcut>> {
        let db = self.db.lock();
        let pos: i64 = db.query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM shortcuts", [], |r| r.get(0))?;
        let label = if label.trim().is_empty() { target } else { label.trim() };
        match db.execute(
            "INSERT INTO shortcuts(kind, label, target, position) VALUES(?,?,?,?)",
            params![kind, label, target, pos],
        ) {
            Ok(_) => Ok(Some(Shortcut {
                id: db.last_insert_rowid(),
                kind: kind.into(),
                label: label.into(),
                target: target.into(),
                position: pos,
            })),
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn rename_shortcut(&self, id: i64, label: &str) -> Result<()> {
        if label.trim().is_empty() {
            return Ok(());
        }
        self.exec("UPDATE shortcuts SET label=? WHERE id=?", params![label.trim(), id]).map(drop)
    }

    pub fn remove_shortcut(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM shortcuts WHERE id=?", [id]).map(drop)
    }

    pub fn reorder_shortcuts(&self, ids: &[i64]) -> Result<()> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        for (pos, id) in ids.iter().enumerate() {
            tx.execute("UPDATE shortcuts SET position=? WHERE id=?", params![pos as i64, id])?;
        }
        tx.commit()
    }

    // ---------- fixados (barra, Iniciar, Explorador) ----------
    pub fn pins(&self, place: &str) -> Result<Vec<Pin>> {
        let db = self.db.lock();
        let mut stmt = db.prepare(
            "SELECT id, place, kind, label, target, position FROM pins WHERE place=? ORDER BY position, id",
        )?;
        let rows = stmt.query_map([place], |r| {
            Ok(Pin {
                id: r.get(0)?,
                place: r.get(1)?,
                kind: r.get(2)?,
                label: r.get(3)?,
                target: r.get(4)?,
                position: r.get(5)?,
            })
        })?;
        rows.collect()
    }

    pub fn pinned(&self, place: &str, target: &str) -> Result<Option<Pin>> {
        let key = target.trim().to_lowercase();
        Ok(self.pins(place)?.into_iter().find(|p| p.target.to_lowercase() == key))
    }

    pub fn add_pin(&self, place: &str, kind: &str, label: &str, target: &str, first: bool) -> Result<Option<Pin>> {
        let target = target.trim();
        if !PIN_PLACES.contains(&place) || target.is_empty() || self.pinned(place, target)?.is_some() {
            return Ok(None);
        }
        let label = if label.trim().is_empty() { target } else { label.trim() };
        let db = self.db.lock();
        let pos: i64 = if first {
            db.execute("UPDATE pins SET position=position+1 WHERE place=?", [place])?;
            0
        } else {
            db.query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM pins WHERE place=?", [place], |r| r.get(0))?
        };
        db.execute(
            "INSERT OR IGNORE INTO pins(place, kind, label, target, position) VALUES(?,?,?,?,?)",
            params![place, kind, label, target, pos],
        )?;
        Ok(Some(Pin {
            id: db.last_insert_rowid(),
            place: place.into(),
            kind: kind.into(),
            label: label.into(),
            target: target.into(),
            position: pos,
        }))
    }

    pub fn remove_pin(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM pins WHERE id=?", [id]).map(drop)
    }

    pub fn rename_pin(&self, id: i64, label: &str) -> Result<()> {
        if label.trim().is_empty() {
            return Ok(());
        }
        self.exec("UPDATE pins SET label=? WHERE id=?", params![label.trim(), id]).map(drop)
    }

    pub fn reorder_pins(&self, ids: &[i64]) -> Result<()> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        for (pos, id) in ids.iter().enumerate() {
            tx.execute("UPDATE pins SET position=? WHERE id=?", params![pos as i64, id])?;
        }
        tx.commit()
    }

    /// O app mudou de endereço (atalho novo, virou pacote da Loja): fixados, atalhos e recentes
    /// passam a apontar para o novo. Onde o novo já existe, o antigo só sai.
    pub fn retarget(&self, old: &str, kind: &str, new: &str) -> Result<()> {
        let (old, new) = (old.trim(), new.trim());
        if old.is_empty() || new.is_empty() || old.eq_ignore_ascii_case(new) {
            return Ok(());
        }
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        for table in ["pins", "shortcuts", "launches"] {
            tx.execute(&format!("UPDATE OR IGNORE {table} SET kind=?, target=? WHERE target=?"), params![kind, new, old])?;
            tx.execute(&format!("DELETE FROM {table} WHERE target=?"), [old])?;
        }
        tx.commit()
    }

    // ---------- histórico da busca e do Iniciar ----------
    pub fn record_launch(&self, kind: &str, label: &str, target: &str, ts: Option<f64>) -> Result<()> {
        if target.is_empty() {
            return Ok(());
        }
        let db = self.db.lock();
        db.execute(
            "INSERT INTO launches(target, kind, label, ts, count) VALUES(?,?,?,?,1) \
             ON CONFLICT(target) DO UPDATE SET kind=excluded.kind, label=excluded.label, ts=excluded.ts, \
             count=count+1",
            params![target, kind, label, ts.unwrap_or_else(now_ts)],
        )?;
        db.execute(
            "DELETE FROM launches WHERE target NOT IN (SELECT target FROM launches ORDER BY ts DESC LIMIT ?)",
            [MAX_LAUNCHES],
        )?;
        Ok(())
    }

    pub fn launches(&self, limit: i64) -> Result<Vec<Launch>> {
        let db = self.db.lock();
        let mut stmt =
            db.prepare("SELECT target, kind, label, ts, count FROM launches ORDER BY ts DESC LIMIT ?")?;
        let rows = stmt.query_map([limit], |r| {
            Ok(Launch { target: r.get(0)?, kind: r.get(1)?, label: r.get(2)?, ts: r.get(3)?, count: r.get(4)? })
        })?;
        rows.collect()
    }

    pub fn forget_launch(&self, target: &str) -> Result<()> {
        self.exec("DELETE FROM launches WHERE target=?", [target]).map(drop)
    }

    pub fn clear_launches(&self) -> Result<()> {
        self.exec("DELETE FROM launches", []).map(drop)
    }

    // ---------- agenda ----------
    pub fn add_event(&self, title: &str, day: NaiveDate, start: Option<NaiveTime>, end: Option<NaiveTime>) -> Result<Event> {
        let fmt = |t: Option<NaiveTime>| t.map(|t| t.format("%H:%M").to_string());
        let db = self.db.lock();
        db.execute(
            "INSERT INTO events(title, day, start, end) VALUES(?,?,?,?)",
            params![title.trim(), day.format("%Y-%m-%d").to_string(), fmt(start), fmt(end)],
        )?;
        Ok(Event { id: db.last_insert_rowid(), title: title.trim().into(), day, start, end, notes: String::new() })
    }

    pub fn remove_event(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM events WHERE id=?", [id]).map(drop)
    }

    pub fn events_on(&self, day: NaiveDate) -> Result<Vec<Event>> {
        self.events("WHERE day=?", vec![day.format("%Y-%m-%d").to_string()])
    }

    pub fn upcoming_events(&self, start: Option<NaiveDate>, days: i64) -> Result<Vec<Event>> {
        let first = start.unwrap_or_else(|| Local::now().date_naive());
        let last = first + Duration::days(days);
        self.events(
            "WHERE day>=? AND day<?",
            vec![first.format("%Y-%m-%d").to_string(), last.format("%Y-%m-%d").to_string()],
        )
    }

    pub fn next_event(&self, now: Option<NaiveDateTime>) -> Result<Option<Event>> {
        let now = now.unwrap_or_else(|| Local::now().naive_local());
        let minute = NaiveTime::from_hms_opt(
            chrono::Timelike::hour(&now.time()),
            chrono::Timelike::minute(&now.time()),
            0,
        )
        .unwrap_or(now.time());
        for event in self.upcoming_events(Some(now.date()), 30)? {
            if event.day > now.date() {
                return Ok(Some(event));
            }
            match event.end.or(event.start) {
                None => return Ok(Some(event)),
                Some(limit) if limit >= minute => return Ok(Some(event)),
                _ => {}
            }
        }
        Ok(None)
    }

    pub fn days_with_events(&self, year: i32, month: u32) -> Result<Vec<u32>> {
        let db = self.db.lock();
        let mut stmt = db.prepare("SELECT DISTINCT day FROM events WHERE day LIKE ?")?;
        let rows = stmt.query_map([format!("{year:04}-{month:02}-%")], |r| r.get::<_, String>(0))?;
        let mut days: Vec<u32> = rows.filter_map(|d| d.ok()?.get(8..10)?.parse().ok()).collect();
        days.sort_unstable();
        days.dedup();
        Ok(days)
    }

    fn events(&self, filter: &str, args: Vec<String>) -> Result<Vec<Event>> {
        let db = self.db.lock();
        let mut stmt = db.prepare(&format!(
            "SELECT id, title, day, start, end, notes FROM events {filter} ORDER BY day, start IS NOT NULL, start"
        ))?;
        let parse_time = |s: Option<String>| s.and_then(|s| NaiveTime::parse_from_str(s.get(..5)?, "%H:%M").ok());
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, title, day, start, end, notes) = row?;
            let Ok(day) = NaiveDate::parse_from_str(&day, "%Y-%m-%d") else { continue };
            out.push(Event { id, title, day, start: parse_time(start), end: parse_time(end), notes: notes.unwrap_or_default() });
        }
        Ok(out)
    }

    // ---------- tarefas ----------
    pub fn lists(&self) -> Result<Vec<TaskList>> {
        let db = self.db.lock();
        let mut stmt = db.prepare("SELECT id, name FROM lists ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok(TaskList { id: r.get(0)?, name: r.get(1)? }))?;
        rows.collect()
    }

    pub fn add_list(&self, name: &str) -> Result<TaskList> {
        let base = if name.trim().is_empty() { "Nova lista".to_string() } else { name.trim().to_string() };
        let db = self.db.lock();
        let mut name = base.clone();
        let mut n = 2;
        while db.query_row("SELECT 1 FROM lists WHERE name=?", [&name], |_| Ok(())).optional()?.is_some() {
            name = format!("{base} {n}");
            n += 1;
        }
        db.execute("INSERT INTO lists(name) VALUES(?)", [&name])?;
        Ok(TaskList { id: db.last_insert_rowid(), name })
    }

    pub fn rename_list(&self, id: i64, name: &str) -> bool {
        self.exec("UPDATE lists SET name=? WHERE id=?", params![name.trim(), id]).is_ok()
    }

    pub fn remove_list(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM list_items WHERE list_id=?", [id])?;
        self.exec("DELETE FROM lists WHERE id=?", [id])?;
        if self.lists()?.is_empty() {
            self.add_list("Geral")?;
        }
        Ok(())
    }

    pub fn items(&self, list_id: i64) -> Result<Vec<TaskItem>> {
        let db = self.db.lock();
        let mut stmt = db.prepare(
            "SELECT id, list_id, text, done, position FROM list_items WHERE list_id=? ORDER BY done, position, id",
        )?;
        let rows = stmt.query_map([list_id], |r| {
            Ok(TaskItem {
                id: r.get(0)?,
                list_id: r.get(1)?,
                text: r.get(2)?,
                done: r.get::<_, i64>(3)? != 0,
                position: r.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub fn add_item(&self, list_id: i64, text: &str) -> Result<TaskItem> {
        let db = self.db.lock();
        let pos: i64 = db.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM list_items WHERE list_id=?",
            [list_id],
            |r| r.get(0),
        )?;
        db.execute(
            "INSERT INTO list_items(list_id, text, position) VALUES(?,?,?)",
            params![list_id, text.trim(), pos],
        )?;
        Ok(TaskItem { id: db.last_insert_rowid(), list_id, text: text.trim().into(), done: false, position: pos })
    }

    pub fn set_done(&self, id: i64, done: bool) -> Result<()> {
        self.exec("UPDATE list_items SET done=? WHERE id=?", params![done as i64, id]).map(drop)
    }

    pub fn edit_item(&self, id: i64, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        self.exec("UPDATE list_items SET text=? WHERE id=?", params![text.trim(), id]).map(drop)
    }

    pub fn remove_item(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM list_items WHERE id=?", [id]).map(drop)
    }

    pub fn clear_done(&self, list_id: i64) -> Result<usize> {
        self.exec("DELETE FROM list_items WHERE list_id=? AND done=1", [list_id])
    }

    pub fn pending_count(&self, list_id: i64) -> Result<i64> {
        self.db
            .lock()
            .query_row("SELECT COUNT(*) FROM list_items WHERE list_id=? AND done=0", [list_id], |r| r.get(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("ventude.db")).unwrap();
        (dir, store)
    }

    #[test]
    fn pins_launches_and_retarget() {
        let (_dir, s) = store();
        assert_eq!(s.lists().unwrap()[0].name, "Geral");
        s.add_pin("start", "app", "Claude", r"C:\old\Claude.lnk", false).unwrap();
        assert!(s.add_pin("start", "app", "Claude", r"c:\OLD\claude.lnk", false).unwrap().is_none());
        assert!(s.add_pin("nada", "app", "X", "x", false).unwrap().is_none());
        s.record_launch("app", "Claude", r"C:\old\Claude.lnk", Some(1.0)).unwrap();
        s.retarget(r"C:\old\Claude.lnk", "uwp", "Claude_pzs8sxrjxfjjc!Claude").unwrap();
        let pins = s.pins("start").unwrap();
        assert_eq!((pins[0].kind.as_str(), pins[0].target.as_str()), ("uwp", "Claude_pzs8sxrjxfjjc!Claude"));
        assert_eq!(s.launches(5).unwrap()[0].target, "Claude_pzs8sxrjxfjjc!Claude");
        let first = s.add_pin("start", "folder", "Docs", r"C:\Docs", true).unwrap().unwrap();
        assert_eq!(s.pins("start").unwrap()[0].id, first.id);
    }

    #[test]
    fn settings_cache_secrets_events_tasks() {
        let (_dir, s) = store();
        s.set_setting("theme", &serde_json::json!({"accent": "#6EE7B7"})).unwrap();
        assert_eq!(s.setting("theme").unwrap().unwrap()["accent"], "#6EE7B7");
        s.cache_set("k", &serde_json::json!([1, 2]), 60.0).unwrap();
        assert_eq!(s.cache_get("k", false).unwrap().unwrap(), serde_json::json!([1, 2]));
        s.cache_set("old", &serde_json::json!(1), -1.0).unwrap();
        assert!(s.cache_get("old", false).unwrap().is_none());
        assert!(s.cache_get("old", true).unwrap().is_some());
        s.set_secret("claude", "sk-1").unwrap();
        assert_eq!(s.secret("claude").unwrap(), "sk-1");
        s.set_secret("claude", "  ").unwrap();
        assert_eq!(s.secret("claude").unwrap(), "");

        let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0);
        s.add_event("Reunião", day, t(14, 0), t(15, 0)).unwrap();
        s.add_event("Feriado", day, None, None).unwrap();
        let events = s.events_on(day).unwrap();
        assert_eq!(events[0].title, "Feriado");
        assert_eq!(events[1].when(), "14:00–15:00");
        let now = day.and_hms_opt(14, 30, 0).unwrap();
        assert_eq!(s.next_event(Some(now)).unwrap().unwrap().title, "Feriado");
        assert_eq!(s.days_with_events(2026, 12).unwrap(), vec![17]);

        let list = s.add_list("Geral").unwrap();
        assert_eq!(list.name, "Geral 2");
        let item = s.add_item(list.id, " pão ").unwrap();
        s.set_done(item.id, true).unwrap();
        assert_eq!(s.pending_count(list.id).unwrap(), 0);
        assert_eq!(s.clear_done(list.id).unwrap(), 1);
    }
}
