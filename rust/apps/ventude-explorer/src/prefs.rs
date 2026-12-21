//! Preferências do explorador, guardadas no mesmo banco do Ventude (`meta`, chave `explorer`).

use serde_json::{Value, json};
use ventude_core::Store;

use crate::listing::SortKey;

const KEY: &str = "explorer";

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub grid: bool,
    pub hidden: bool,
    pub sort: SortKey,
    pub desc: bool,
    pub preview: bool,
    pub sidebar: f32,
    /// Abas abertas na última vez ("" = Início) e qual estava ativa.
    pub tabs: Vec<String>,
    pub active: usize,
    /// Perguntar antes de mandar para a Lixeira.
    pub confirm_recycle: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { grid: false, hidden: false, sort: SortKey::Name, desc: false, preview: false, sidebar: 232.0, tabs: Vec::new(), active: 0, confirm_recycle: true }
    }
}

impl Prefs {
    pub fn load(store: Option<&Store>) -> Self {
        let raw = store.and_then(|s| s.meta(KEY).ok().flatten());
        let Some(value) = raw.and_then(|r| serde_json::from_str::<Value>(&r).ok()) else { return Self::default() };
        let d = Self::default();
        Self {
            grid: value["grid"].as_bool().unwrap_or(d.grid),
            hidden: value["hidden"].as_bool().unwrap_or(d.hidden),
            sort: SortKey::from_index(value["sort"].as_i64().unwrap_or(0) as i32),
            desc: value["desc"].as_bool().unwrap_or(d.desc),
            preview: value["preview"].as_bool().unwrap_or(d.preview),
            sidebar: value["sidebar"].as_f64().map(|v| v as f32).unwrap_or(d.sidebar).clamp(160.0, 420.0),
            tabs: value["tabs"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
            active: value["active"].as_u64().unwrap_or(0) as usize,
            confirm_recycle: value["confirm_recycle"].as_bool().unwrap_or(d.confirm_recycle),
        }
    }

    pub fn save(&self, store: Option<&Store>) {
        let Some(store) = store else { return };
        let value = json!({
            "grid": self.grid,
            "hidden": self.hidden,
            "sort": self.sort.index(),
            "desc": self.desc,
            "preview": self.preview,
            "sidebar": self.sidebar,
            "tabs": self.tabs,
            "active": self.active,
            "confirm_recycle": self.confirm_recycle,
        });
        if let Err(e) = store.set_meta(KEY, &value.to_string()) {
            log::warn!("não salvou as preferências do explorador: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("ventude-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(dir.join("v.db")).unwrap();
        assert_eq!(Prefs::load(Some(&store)), Prefs::default());
        let prefs = Prefs { grid: true, sort: SortKey::Size, desc: true, tabs: vec!["".into(), r"C:\x".into()], active: 1, ..Default::default() };
        prefs.save(Some(&store));
        assert_eq!(Prefs::load(Some(&store)), prefs);
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }
}
