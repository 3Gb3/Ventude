//! Estante temporária: segura arquivos, imagens, links, textos e cores enquanto você troca de janela
//! (as mesmas regras da versão em Python).
//!
//! - O que você solta na ilha (ou cola) fica até fechar o Ventude.
//! - Com o histórico ligado, o que você copia (Ctrl + C) também entra, marcado como "copiado"; ficam
//!   os 20 mais recentes. O que vem de gerenciadores de senha fica de fora (quem lê a área de
//!   transferência decide isso antes de chegar aqui).
//! - Itens fixados sobrevivem ao fechar: ficam no SQLite (e as imagens numa pasta própria).

use std::path::{Path, PathBuf};

use crate::Store;
use crate::paths::app_data_dir;

pub const CLIP_LIMIT: usize = 20;
pub const TEXT_LIMIT: usize = 20_000;
pub const IMAGE_SUFFIXES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

#[derive(Debug, Clone, PartialEq)]
pub struct ShelfItem {
    pub id: i64,
    /// file | folder | image | link | text | color
    pub kind: String,
    /// Caminho, URL, texto ou #RRGGBB.
    pub value: String,
    pub name: String,
    pub added: f64,
    /// Arquivo criado pelo Ventude (apagado ao remover).
    pub temporary: bool,
    /// "drop" (soltou/colou) ou "clip" (copiou com Ctrl + C).
    pub source: String,
    pub pinned: bool,
}

impl ShelfItem {
    pub fn is_path(&self) -> bool {
        matches!(self.kind.as_str(), "file" | "folder" | "image")
    }
}

/// Pasta das imagens soltas sem arquivo (apagada ao abrir).
pub fn shelf_dir() -> PathBuf {
    let dir = app_data_dir().join("estante");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Pasta das imagens fixadas (sobrevivem ao fechar).
pub fn pinned_dir() -> PathBuf {
    let dir = app_data_dir().join("estante-fixados");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn is_hex_color(text: &str) -> bool {
    let Some(hex) = text.strip_prefix('#') else { return false };
    matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// "https://github.com/a/b" -> "github.com · b" (curto para caber no bloco).
pub fn link_name(url: &str) -> String {
    let rest = url.split_once("//").map(|(_, r)| r).unwrap_or(url).trim_end_matches('/');
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.strip_prefix("www.").unwrap_or(host);
    let tail = path.rsplit('/').next().unwrap_or_default();
    if tail.is_empty() { host.to_string() } else { format!("{host} · {}", tail.chars().take(30).collect::<String>()) }
}

/// (tipo, valor, nome) de um texto: cor HEX, link ou texto comum.
pub fn classify_text(text: &str) -> (String, String, String) {
    let text = text.trim();
    if is_hex_color(text) {
        return ("color".into(), text.to_uppercase(), text.to_uppercase());
    }
    if (text.starts_with("http://") || text.starts_with("https://")) && !text.chars().any(char::is_whitespace) {
        return ("link".into(), text.into(), link_name(text));
    }
    let first: String = text.lines().next().unwrap_or_default().chars().take(60).collect();
    ("text".into(), text.chars().take(TEXT_LIMIT).collect(), first)
}

fn kind_of_path(path: &Path) -> &'static str {
    if path.is_dir() {
        "folder"
    } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGE_SUFFIXES.contains(&e.to_lowercase().as_str())) {
        "image"
    } else {
        "file"
    }
}

#[derive(Default)]
pub struct Shelf {
    pub items: Vec<ShelfItem>,
    next_id: i64,
}

impl Shelf {
    /// Abre a estante: limpa as imagens temporárias da sessão anterior e carrega os fixados.
    pub fn load(store: Option<&Store>) -> Self {
        let _ = std::fs::remove_dir_all(app_data_dir().join("estante"));
        let mut shelf = Self::default();
        if let Some(store) = store {
            for (kind, value, name, added) in store.shelf_pins().unwrap_or_default() {
                if matches!(kind.as_str(), "file" | "folder" | "image") && !Path::new(&value).exists() {
                    let _ = store.remove_shelf_pin(&value);
                    continue;
                }
                let id = shelf.new_id();
                shelf.items.push(ShelfItem { id, kind, value, name, added, temporary: false, source: "drop".into(), pinned: true });
            }
        }
        shelf
    }

    fn new_id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }

    /// Itens que você soltou/colou ou fixou (o histórico de cópias não conta na pílula).
    pub fn dropped_count(&self) -> usize {
        self.items.iter().filter(|i| i.source != "clip" || i.pinned).count()
    }

    fn add(&mut self, kind: &str, value: &str, name: &str, temporary: bool, source: &str, now: f64) -> bool {
        if let Some(pos) = self.items.iter().position(|i| i.value == value) {
            if source == "clip" && pos != 0 {
                let item = self.items.remove(pos); // copiou de novo: volta para o topo
                self.items.insert(0, item);
                return true;
            }
            return false;
        }
        let id = self.new_id();
        self.items.insert(
            0,
            ShelfItem { id, kind: kind.into(), value: value.into(), name: name.into(), added: now, temporary, source: source.into(), pinned: false },
        );
        if source == "clip" {
            self.trim();
        }
        true
    }

    fn trim(&mut self) {
        let extra: Vec<i64> = self.items.iter().filter(|i| i.source == "clip" && !i.pinned).skip(CLIP_LIMIT).map(|i| i.id).collect();
        for id in extra {
            if let Some(pos) = self.items.iter().position(|i| i.id == id) {
                let item = self.items.remove(pos);
                delete_file(&item);
            }
        }
    }

    /// Arquivos, pastas e links. Devolve quantos entraram.
    pub fn add_paths(&mut self, paths: &[String], source: &str, now: f64) -> usize {
        let mut added = 0;
        for raw in paths {
            let raw = raw.trim();
            if raw.starts_with("http://") || raw.starts_with("https://") {
                added += self.add("link", raw, &link_name(raw), false, source, now) as usize;
                continue;
            }
            let path = Path::new(raw);
            if !raw.is_empty() && path.exists() {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| raw.to_string());
                added += self.add(kind_of_path(path), raw, &name, false, source, now) as usize;
            }
        }
        added
    }

    pub fn add_text(&mut self, text: &str, source: &str, now: f64) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        let (kind, value, name) = classify_text(text);
        self.add(&kind, &value, &name, false, source, now)
    }

    /// Imagem já salva pelo Ventude numa pasta temporária (veio da área de transferência).
    pub fn add_image_file(&mut self, path: &Path, source: &str, now: f64) -> bool {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.add("image", &path.to_string_lossy(), &name, true, source, now)
    }

    pub fn get(&self, id: i64) -> Option<&ShelfItem> {
        self.items.iter().find(|i| i.id == id)
    }

    /// Fixa (ou solta) um item. Imagens temporárias mudam para a pasta dos fixados.
    pub fn pin(&mut self, id: i64, on: bool, store: Option<&Store>) -> bool {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else { return false };
        let mut item = self.items[pos].clone();
        if on && !item.pinned {
            if item.temporary {
                let source = PathBuf::from(&item.value);
                let target = pinned_dir().join(source.file_name().unwrap_or_default());
                if std::fs::copy(&source, &target).is_err() {
                    return false;
                }
                let _ = std::fs::remove_file(&source);
                item.value = target.to_string_lossy().to_string();
                item.temporary = false;
            }
            item.pinned = true;
            if let Some(store) = store {
                let _ = store.add_shelf_pin(&item.kind, &item.value, &item.name, item.added);
            }
        } else if !on && item.pinned {
            if let Some(store) = store {
                let _ = store.remove_shelf_pin(&item.value);
            }
            let owned = Path::new(&item.value).parent() == Some(pinned_dir().as_path());
            item.pinned = false;
            item.temporary = item.temporary || owned;
        }
        self.items[pos] = item;
        true
    }

    pub fn remove(&mut self, id: i64, store: Option<&Store>) {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else { return };
        let item = self.items.remove(pos);
        if item.pinned
            && let Some(store) = store
        {
            let _ = store.remove_shelf_pin(&item.value);
            if Path::new(&item.value).parent() == Some(pinned_dir().as_path()) {
                let _ = std::fs::remove_file(&item.value);
            }
        }
        delete_file(&item);
    }

    /// Tira tudo que não está fixado.
    pub fn clear(&mut self) {
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items).into_iter().partition(|i| i.pinned);
        self.items = keep;
        for item in gone {
            delete_file(&item);
        }
    }
}

fn delete_file(item: &ShelfItem) {
    if item.temporary {
        let _ = std::fs::remove_file(&item.value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_text_like_python() {
        assert_eq!(classify_text(" #a1b2c3 ").0, "color");
        assert_eq!(classify_text("#a1b2c3").1, "#A1B2C3");
        assert_eq!(classify_text("#12").0, "text");
        assert_eq!(classify_text("https://github.com/a/b").2, "github.com · b");
        assert_eq!(classify_text("https://a.com/x y").0, "text");
        assert_eq!(classify_text("linha um\nlinha dois").2, "linha um");
        assert_eq!(link_name("https://www.exemplo.com/"), "exemplo.com");
    }

    #[test]
    fn history_keeps_twenty_and_moves_repeats_up() {
        let mut shelf = Shelf::default();
        assert!(shelf.add_text("guardado", "drop", 1.0));
        assert!(!shelf.add_text("guardado", "drop", 2.0), "repetido não entra");
        for n in 0..25 {
            shelf.add_text(&format!("copiado {n}"), "clip", 3.0);
        }
        assert_eq!(shelf.items.iter().filter(|i| i.source == "clip").count(), CLIP_LIMIT);
        assert!(shelf.items.iter().any(|i| i.value == "guardado"), "o que você soltou não sai pelo limite");
        assert!(shelf.add_text("copiado 10", "clip", 4.0));
        assert_eq!(shelf.items[0].value, "copiado 10", "copiou de novo: volta para o topo");
        assert_eq!(shelf.dropped_count(), 1);
        shelf.clear();
        assert!(shelf.items.is_empty());
    }

    #[test]
    fn paths_and_links() {
        let mut shelf = Shelf::default();
        let dir = std::env::temp_dir();
        let n = shelf.add_paths(&[dir.to_string_lossy().to_string(), "C:\\nao\\existe.txt".into(), "https://x.com/y".into()], "drop", 1.0);
        assert_eq!(n, 2);
        assert_eq!(shelf.items[0].kind, "link");
        assert_eq!(shelf.items[1].kind, "folder");
    }
}
