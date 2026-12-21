//! Log em arquivo (`ventude.log` na pasta de dados), como a versão em Python: até 1 MB, com duas
//! cópias antigas (`ventude.log.1`, `ventude.log.2`). Nunca registre segredos aqui.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use log::{Level, LevelFilter, Metadata, Record};

const MAX_BYTES: u64 = 1_000_000;
const BACKUPS: u32 = 2;

struct FileLogger {
    path: PathBuf,
    file: Mutex<Option<File>>,
    level: LevelFilter,
}

fn open(path: &Path) -> Option<File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// Gira `ventude.log` -> `.1` -> `.2` quando passa do limite.
pub fn rotate(path: &Path, max_bytes: u64, backups: u32) {
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) < max_bytes {
        return;
    }
    let numbered = |n: u32| PathBuf::from(format!("{}.{n}", path.display()));
    let _ = std::fs::remove_file(numbered(backups));
    for n in (1..backups).rev() {
        let _ = std::fs::rename(numbered(n), numbered(n + 1));
    }
    let _ = std::fs::rename(path, numbered(1));
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.level && (metadata.target().starts_with("ventude") || metadata.level() <= Level::Warn)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!("{} {:<5} {}: {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), record.level(), record.target(), record.args());
        if std::env::var_os("VENTUDE_LOG_STDERR").is_some() {
            eprint!("{line}");
        }
        let Ok(mut slot) = self.file.lock() else { return };
        if slot.as_ref().and_then(|f| f.metadata().ok()).is_some_and(|m| m.len() >= MAX_BYTES) {
            *slot = None;
            rotate(&self.path, MAX_BYTES, BACKUPS);
        }
        if slot.is_none() {
            *slot = open(&self.path);
        }
        if let Some(file) = slot.as_mut() {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Ok(mut slot) = self.file.lock()
            && let Some(file) = slot.as_mut()
        {
            let _ = file.flush();
        }
    }
}

/// Liga o log em `ventude.log` (nível pelo `RUST_LOG`: error, warn, info, debug; padrão info).
pub fn init() {
    let path = crate::paths::app_data_dir().join("ventude.log");
    rotate(&path, MAX_BYTES, BACKUPS);
    let level = match std::env::var("RUST_LOG").unwrap_or_default().to_lowercase().as_str() {
        "error" => LevelFilter::Error,
        "warn" => LevelFilter::Warn,
        "debug" => LevelFilter::Debug,
        "trace" => LevelFilter::Trace,
        _ => LevelFilter::Info,
    };
    let logger = FileLogger { file: Mutex::new(open(&path)), path, level };
    if log::set_logger(Box::leak(Box::new(logger))).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::rotate;

    #[test]
    fn rotates_old_logs() {
        let dir = std::env::temp_dir().join(format!("ventude-logs-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("ventude.log");
        std::fs::write(&path, "x".repeat(20)).unwrap();
        std::fs::write(dir.join("ventude.log.1"), "velho").unwrap();
        rotate(&path, 10, 2);
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(dir.join("ventude.log.1")).unwrap().len(), 20);
        assert_eq!(std::fs::read_to_string(dir.join("ventude.log.2")).unwrap(), "velho");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
