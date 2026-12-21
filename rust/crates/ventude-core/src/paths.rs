//! Onde ficam os dados do Ventude.

use std::path::PathBuf;

/// `%APPDATA%\Ventude` (a mesma pasta da versão em Python). `VENTUDE_HOME` sobrescreve (testes).
pub fn app_data_dir() -> PathBuf {
    let base = if let Some(dir) = std::env::var_os("VENTUDE_HOME") {
        PathBuf::from(dir)
    } else if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata).join("Ventude")
    } else {
        user_home().join(".ventude")
    };
    let _ = std::fs::create_dir_all(&base);
    base
}

/// Pasta do usuário (onde ficam `.claude`, `.codex`...). `VENTUDE_USER_HOME` sobrescreve.
pub fn user_home() -> PathBuf {
    if let Some(dir) = std::env::var_os("VENTUDE_USER_HOME") {
        return PathBuf::from(dir);
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// O banco único.
pub fn database() -> PathBuf {
    app_data_dir().join("ventude.db")
}
