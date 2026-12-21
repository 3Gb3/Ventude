//! Pasta privativa no explorador: senha, lista vinda do índice cifrado, guardar (arrastando ou por
//! "Adicionar"), abrir (cópia temporária decifrada), restaurar, salvar cópia, renomear, excluir e
//! bloquear (botão, inatividade e ao fechar a janela).
//!
//! Os itens aparecem com caminhos de mentira (`ventude:privado\Pasta\arquivo.txt`): o resto do
//! explorador navega, seleciona e ordena por eles como se fossem pastas de verdade, e cada ação que
//! tocaria o disco passa por aqui.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use slint::SharedString;
use ventude_core::fmt;
use ventude_core::vault::{self, Cost, Imported, Unlocked, Vault};
use ventude_win::{ComApartment, launch};
use zeroize::Zeroizing;

use super::overlay::{Ask, Item, OpenMenu, dialog, names_list};
use super::{App, View, post};
use crate::listing::Entry;

pub const PRIVATE: &str = "ventude:privado";
pub const LABEL: &str = "Pasta privativa";
/// Sem mexer na pasta privativa por este tempo, ela tranca sozinha.
const AUTO_LOCK: Duration = Duration::from_secs(5 * 60);
const MIN_PASSWORD: usize = 6;

// Itens dos menus (acima dos do resto do explorador).
pub const X_TO_PRIVATE: u32 = 0x700A;
const X_OPEN: u32 = 0x7010;
const X_RESTORE: u32 = 0x7011;
const X_SAVE: u32 = 0x7012;
const X_RENAME: u32 = 0x7013;
const X_DELETE: u32 = 0x7014;
const X_NEW_FOLDER: u32 = 0x7015;
const X_ADD: u32 = 0x7016;
const X_LOCK: u32 = 0x7017;
const X_PASSWORD: u32 = 0x7018;
const X_NEW_TAB: u32 = 0x7019;

// Marcas das escolhas do Windows (janela "Abrir").
const PICK_ADD: u32 = 3;
const PICK_SAVE: u32 = 4;

/// Caminho dentro da pasta privativa ("" = raiz), se `path` for dela.
pub fn rel_of(path: &str) -> Option<String> {
    let head = path.get(..PRIVATE.len())?;
    if !head.eq_ignore_ascii_case(PRIVATE) {
        return None;
    }
    match &path[PRIVATE.len()..] {
        "" => Some(String::new()),
        rest => rest.strip_prefix('\\').map(|r| r.trim_end_matches('\\').to_string()),
    }
}

pub fn path_of(rel: &str) -> String {
    if rel.is_empty() { PRIVATE.to_string() } else { format!("{PRIVATE}\\{rel}") }
}

fn noun(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// Arquivo vazio com a extensão, para o Windows dar o ícone do tipo (os itens da pasta privativa
/// não existem no disco). Pastas usam a própria pasta dos modelos.
pub fn icon_stub(ext: &str, is_dir: bool) -> String {
    let dir = std::env::temp_dir().join("Ventude").join("icones");
    let _ = std::fs::create_dir_all(&dir);
    if is_dir {
        return dir.to_string_lossy().into_owned();
    }
    let ext: String = ext.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).take(16).collect();
    let file = dir.join(if ext.is_empty() { "icone".to_string() } else { format!("icone.{ext}") });
    if !file.exists() {
        let _ = std::fs::write(&file, b"");
    }
    file.to_string_lossy().into_owned()
}

/// Cópias decifradas para abrir: `%TEMP%\Ventude\privado-<processo>`.
fn temp_root() -> PathBuf {
    std::env::temp_dir().join("Ventude")
}

/// Apaga cópias temporárias que sobraram de janelas que já fecharam.
pub fn clean_stale_temp() {
    let Ok(read) = std::fs::read_dir(temp_root()) else { return };
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.strip_prefix("privado-").and_then(|p| p.parse::<u32>().ok()) else { continue };
        if pid != std::process::id() && !launch::process_alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl App {
    pub(super) fn in_private(&self) -> bool {
        self.view_kind == View::Private
    }

    fn private_rel(&self) -> String {
        rel_of(self.current()).unwrap_or_default()
    }

    pub(super) fn touch_private(&mut self) {
        if self.in_private() {
            self.vault_touch = Instant::now();
        }
    }

    /// O que a pasta privativa mostra em `rel` (vazio enquanto trancada).
    pub(super) fn private_entries(&self, rel: &str) -> Result<Vec<Entry>, String> {
        let Some(vault) = &self.vault else { return Ok(Vec::new()) };
        if !vault.is_folder(rel) {
            return Err("Esta pasta não existe mais na pasta privativa.".into());
        }
        Ok(vault
            .children(rel)
            .into_iter()
            .map(|i| Entry::virtual_item(&i.name, path_of(&i.rel()), i.is_dir, i.size, i.modified, i.added))
            .collect())
    }

    /// Senha, criar ou trocar: o que a tela da pasta privativa pede agora.
    pub(super) fn sync_lock(&self) {
        let Some(ui) = self.ui() else { return };
        let private = self.in_private();
        let mode = if !private {
            0
        } else if self.vault.is_none() {
            if Vault::new(Vault::default_dir()).exists() { 1 } else { 2 }
        } else if self.changing_password {
            3
        } else {
            0
        };
        if ui.get_lock_mode() != mode {
            ui.set_lock_error(SharedString::new());
        }
        ui.set_lock_mode(mode);
        ui.set_lock_busy(self.vault_busy);
        ui.set_private_view(private);
        ui.set_private_open(private && self.vault.is_some() && !self.changing_password);
    }

    fn clear_lock_fields(&self) {
        if let Some(ui) = self.ui() {
            ui.set_lock_a(SharedString::new());
            ui.set_lock_b(SharedString::new());
            ui.set_lock_c(SharedString::new());
        }
    }

    fn lock_error(&mut self, text: &str) {
        self.vault_busy = false;
        if let Some(ui) = self.ui() {
            ui.set_lock_error(text.into());
            ui.set_lock_busy(false);
        }
    }

    // ------------------------------------------------------------------ senha

    pub fn lock_submit(&mut self) {
        let Some(ui) = self.ui() else { return };
        if self.vault_busy {
            return;
        }
        let a = Zeroizing::new(ui.get_lock_a().to_string());
        let b = Zeroizing::new(ui.get_lock_b().to_string());
        let c = Zeroizing::new(ui.get_lock_c().to_string());
        let dir = Vault::default_dir();
        match ui.get_lock_mode() {
            1 => {
                if a.is_empty() {
                    return self.lock_error("Digite a senha.");
                }
                self.vault_busy = true;
                std::thread::spawn(move || {
                    let result = Vault::new(dir).unlock(&a).map_err(|e| e.to_string());
                    post(move |app| app.on_unlocked(result));
                });
            }
            2 => {
                if a.chars().count() < MIN_PASSWORD {
                    return self.lock_error(&format!("Use pelo menos {MIN_PASSWORD} caracteres."));
                }
                if *a != *b {
                    return self.lock_error("As duas senhas não são iguais.");
                }
                self.vault_busy = true;
                std::thread::spawn(move || {
                    let result = Vault::new(dir).create(&a, Cost::DEFAULT).map_err(|e| e.to_string());
                    post(move |app| app.on_unlocked(result));
                });
            }
            3 => {
                let Some(vault) = &self.vault else { return };
                if b.chars().count() < MIN_PASSWORD {
                    return self.lock_error(&format!("A senha nova precisa de pelo menos {MIN_PASSWORD} caracteres."));
                }
                if *b != *c {
                    return self.lock_error("As duas senhas novas não são iguais.");
                }
                let sealer = vault.sealer();
                self.vault_busy = true;
                std::thread::spawn(move || {
                    let result = sealer.change_password(&a, &b, Cost::DEFAULT).map_err(|e| e.to_string());
                    post(move |app| app.on_password_changed(result));
                });
            }
            _ => return,
        }
        ui.set_lock_error(SharedString::new());
        ui.set_lock_busy(true);
    }

    pub fn lock_cancel(&mut self) {
        self.changing_password = false;
        self.clear_lock_fields();
        self.sync_lock();
    }

    fn on_unlocked(&mut self, result: Result<Unlocked, String>) {
        self.vault_busy = false;
        match result {
            Ok(vault) => {
                self.clear_lock_fields();
                self.vault = Some(vault);
                self.vault_touch = Instant::now();
                self.changing_password = false;
                if let Some(ui) = self.ui() {
                    ui.set_lock_busy(false);
                    ui.invoke_focus_list();
                }
                if self.in_private() {
                    self.reload();
                }
                self.sync_lock();
                if let Some((files, rel)) = self.pending_import.take() {
                    self.private_import(files, rel);
                }
            }
            Err(e) => {
                if let Some(ui) = self.ui() {
                    ui.set_lock_a(SharedString::new());
                }
                self.lock_error(&e);
            }
        }
    }

    fn on_password_changed(&mut self, result: Result<(), String>) {
        self.vault_busy = false;
        match result {
            Ok(()) => {
                self.clear_lock_fields();
                self.changing_password = false;
                self.sync_lock();
                self.show_message("Senha da pasta privativa trocada.", false);
                if let Some(ui) = self.ui() {
                    ui.invoke_focus_list();
                }
            }
            Err(e) => self.lock_error(&e),
        }
    }

    /// Tranca: a chave sai da memória e as cópias abertas são apagadas.
    pub fn lock_private(&mut self, why: Option<&str>) {
        if self.vault_jobs > 0 {
            self.show_message("Espere terminar de cifrar ou restaurar para bloquear.", true);
            return;
        }
        let was_open = self.vault.take().is_some();
        self.changing_password = false;
        self.pending_import = None;
        let leftovers = self.clean_temp();
        if self.in_private() {
            self.reload();
        }
        self.sync_lock();
        if was_open {
            let text = match (why, leftovers) {
                (_, true) => "Pasta privativa bloqueada. Feche os arquivos abertos dela: a cópia temporária será apagada depois.",
                (Some(why), false) => why,
                (None, false) => "Pasta privativa bloqueada.",
            };
            self.show_message(text, leftovers);
        }
    }

    /// Ao fechar a janela.
    pub fn shutdown_private(&mut self) {
        self.vault = None;
        self.clean_temp();
    }

    /// Apaga as cópias decifradas desta janela. `true` se algo ficou (arquivo ainda aberto).
    fn clean_temp(&mut self) -> bool {
        let Some(dir) = self.temp_dir.take() else { return false };
        if std::fs::remove_dir_all(&dir).is_err() && dir.exists() {
            self.temp_dir = Some(dir);
            return true;
        }
        false
    }

    pub(super) fn private_tick(&mut self) {
        let idle = self.vault_touch.elapsed() >= AUTO_LOCK;
        if self.vault.is_some() && idle && self.vault_jobs == 0 && !self.vault_busy {
            self.lock_private(Some("Pasta privativa bloqueada por inatividade."));
        }
    }

    // ------------------------------------------------------------------ guardar

    /// Cifra arquivos/pastas para `rel`. Trancada: pede a senha e guarda depois.
    pub fn private_import(&mut self, files: Vec<String>, rel: String) {
        let vault_dir = Vault::default_dir();
        let files: Vec<String> =
            files.into_iter().filter(|f| rel_of(f).is_none() && !Path::new(f).starts_with(&vault_dir) && Path::new(f).exists()).collect();
        if files.is_empty() {
            return;
        }
        let Some(vault) = &self.vault else {
            self.pending_import = Some((files, rel));
            if !self.in_private() {
                self.navigate(PRIVATE);
            }
            self.show_message("Digite a senha da pasta privativa para guardar os arquivos.", false);
            return;
        };
        let sealer = vault.sealer();
        self.vault_jobs += 1;
        self.vault_touch = Instant::now();
        let total = files.len();
        self.show_message(&format!("Cifrando {}…", noun(total, "item", "itens")), false);
        std::thread::spawn(move || {
            let mut results = Vec::with_capacity(total);
            let mut bytes = 0u64;
            let mut last = Instant::now();
            for (n, file) in files.iter().enumerate() {
                let result = sealer.import(Path::new(file), &mut |size| {
                    bytes += size;
                    if last.elapsed() >= Duration::from_millis(700) {
                        last = Instant::now();
                        let text = format!("Cifrando… {} de {total} ({})", n + 1, fmt::size(bytes));
                        post(move |app| app.show_message(&text, false));
                    }
                });
                results.push((file.clone(), result.map_err(|e| e.to_string())));
            }
            post(move |app| app.private_imported(rel, results));
        });
    }

    fn private_imported(&mut self, rel: String, results: Vec<(String, Result<Imported, String>)>) {
        self.vault_jobs = self.vault_jobs.saturating_sub(1);
        let Some(vault) = self.vault.as_mut() else { return };
        let _ = vault.reload();
        let dest = if vault.is_folder(&rel) { rel } else { String::new() };
        let (mut stored, mut skipped, mut errors) = (Vec::new(), 0usize, Vec::new());
        let mut names = Vec::new();
        let mut complete = Vec::new();
        for (src, result) in results {
            match result {
                Ok(imported) => {
                    skipped += imported.failed.len();
                    names.push(vault.merge(&dest, &imported));
                    if imported.failed.is_empty() {
                        complete.push(src);
                    }
                    stored.push(imported);
                }
                Err(e) => errors.push(e),
            }
        }
        if let Err(e) = vault.save() {
            // Sem índice salvo, os arquivos cifrados agora não servem para nada.
            let sealer = vault.sealer();
            let _ = vault.reload();
            let ids: Vec<String> = stored.iter().flat_map(|i| i.ids().map(str::to_string).collect::<Vec<_>>()).collect();
            sealer.discard(&ids);
            self.show_message(&format!("Não deu para guardar: {e}"), true);
            return;
        }
        self.vault_touch = Instant::now();
        if self.in_private() {
            self.select_after = Some(names.iter().map(|n| path_of(&vault::join(&dest, n))).collect::<HashSet<_>>());
            self.reload();
        }
        let mut text = format!("{} na pasta privativa.", noun(stored.len(), "item guardado", "itens guardados"));
        if skipped > 0 {
            text.push_str(&format!(" {} não deu para ler.", noun(skipped, "arquivo", "arquivos")));
        }
        if let Some(e) = errors.first() {
            text = if stored.is_empty() { format!("Não deu para guardar: {e}") } else { format!("{text} Falhou: {e}") };
        }
        self.show_message(&text, !errors.is_empty() || skipped > 0);
        if !complete.is_empty() {
            let title = if complete.len() == 1 { "Apagar o original deste PC?".to_string() } else { format!("Apagar os {} originais deste PC?", complete.len()) };
            let text = "Já está tudo cifrado na pasta privativa. Os originais são excluídos de vez (não vão para a Lixeira), para não sobrar uma cópia aberta no disco.";
            let data = dialog(&title, text, &names_list(&complete, 6), "lock", true, &["Manter", "Apagar os originais"], 0, "");
            self.ask(Ask::PrivateOriginals(complete), data);
        }
    }

    pub(super) fn delete_originals(&mut self, items: Vec<String>) {
        let vault_dir = Vault::default_dir();
        std::thread::spawn(move || {
            let mut failed = 0;
            for item in &items {
                let path = Path::new(item);
                if rel_of(item).is_some() || path.starts_with(&vault_dir) {
                    continue;
                }
                let gone = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
                if gone.is_err() {
                    failed += 1;
                }
            }
            let text = if failed == 0 {
                format!("{} apagado{} deste PC.", noun(items.len(), "original", "originais"), if items.len() == 1 { "" } else { "s" })
            } else {
                format!("{} não deu para apagar (em uso?).", noun(failed, "original", "originais"))
            };
            post(move |app| {
                app.show_message(&text, failed > 0);
                app.dirty_at = Some(Instant::now());
            });
        });
    }

    // ------------------------------------------------------------------ abrir, restaurar, salvar

    pub(super) fn private_open_rows(&mut self, rows: &[usize]) {
        let entries: Vec<Entry> = rows.iter().map(|&r| self.entry(r).clone()).collect();
        if entries.len() == 1 && entries[0].is_dir {
            self.navigate(&entries[0].path);
            return;
        }
        for e in entries {
            if e.is_dir {
                self.new_tab(&e.path, false);
            } else {
                self.private_open_file(&e.path);
            }
        }
    }

    fn private_open_file(&mut self, path: &str) {
        let (Some(rel), Some(vault)) = (rel_of(path), &self.vault) else { return };
        let Some(item) = vault.get(&rel).cloned() else { return };
        let sealer = vault.sealer();
        let dir = self.temp_dir.get_or_insert_with(|| temp_root().join(format!("privado-{}", std::process::id()))).clone();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dest_dir = dir.join(format!("{stamp:x}"));
        let dest = dest_dir.join(&item.name);
        let hwnd = self.hwnd;
        self.vault_touch = Instant::now();
        self.show_message(&format!("Abrindo {}…", item.name), false);
        std::thread::spawn(move || {
            let opened = std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string()).and_then(|_| sealer.open_to(&item.id, &dest).map_err(|e| e.to_string()));
            let result = opened.and_then(|_| {
                let _com = ComApartment::sta();
                launch::open(&dest.to_string_lossy(), hwnd)
            });
            if let Err(e) = result {
                post(move |app| app.show_message(&format!("Não abriu: {e}"), true));
            }
        });
    }

    fn downloads(&self) -> String {
        self.known
            .iter()
            .find(|k| k.key == "downloads")
            .map(|k| k.path.to_string_lossy().into_owned())
            .unwrap_or_else(|| ventude_core::paths::user_home().join("Downloads").to_string_lossy().into_owned())
    }

    /// Decifra os itens para fora: no local de origem (`dest` None) ou numa pasta escolhida.
    /// `remove`: depois tira da pasta privativa (Restaurar).
    fn private_export(&mut self, paths: Vec<String>, dest: Option<String>, remove: bool) {
        let Some(vault) = &self.vault else { return };
        let mut jobs = Vec::new();
        for path in &paths {
            let Some(rel) = rel_of(path) else { continue };
            let tree = vault.tree(&rel);
            let Some((top, _)) = tree.first() else { continue };
            let folder = dest
                .clone()
                .or_else(|| (!top.origin.is_empty() && Path::new(&top.origin).is_dir()).then(|| top.origin.clone()))
                .unwrap_or_else(|| self.downloads());
            let name = ventude_win::shell::unique_name(&folder, &top.name);
            jobs.push((rel, tree, folder, name));
        }
        if jobs.is_empty() {
            return;
        }
        let sealer = vault.sealer();
        self.vault_jobs += 1;
        self.vault_touch = Instant::now();
        self.show_message(if remove { "Restaurando…" } else { "Salvando a cópia…" }, false);
        std::thread::spawn(move || {
            let mut done = Vec::new();
            let mut errors = Vec::new();
            for (rel, tree, folder, name) in jobs {
                match sealer.export(&tree, Path::new(&folder), &name) {
                    Ok(out) => done.push((rel, out.to_string_lossy().into_owned())),
                    Err(e) => errors.push(e.to_string()),
                }
            }
            post(move |app| app.private_exported(done, errors, remove));
        });
    }

    fn private_exported(&mut self, done: Vec<(String, String)>, errors: Vec<String>, remove: bool) {
        self.vault_jobs = self.vault_jobs.saturating_sub(1);
        if remove && !done.is_empty() && let Some(vault) = self.vault.as_mut() {
            let _ = vault.reload();
            let ids: Vec<String> = done.iter().flat_map(|(rel, _)| vault.remove(rel)).collect();
            match vault.save() {
                Ok(()) => vault.sealer().discard(&ids),
                Err(e) => self.show_message(&format!("Restaurado, mas a pasta privativa não atualizou: {e}"), true),
            }
            if self.in_private() {
                self.reload();
            }
        }
        if let Some(e) = errors.first() {
            self.show_message(&format!("Falhou: {e}"), true);
            return;
        }
        let place = done.first().and_then(|(_, out)| Path::new(out).parent()).map(|p| self.display_name(&p.to_string_lossy())).unwrap_or_default();
        let verb = if remove { "Restaurado" } else { "Cópia salva" };
        let text = if done.len() == 1 { format!("{verb} em {place}.") } else { format!("{verb}s {} itens em {place}.", done.len()) };
        self.show_message(&text, false);
    }

    // ------------------------------------------------------------------ pastas, nomes e exclusão

    pub(super) fn private_new_folder(&mut self) {
        let rel = self.private_rel();
        let Some(vault) = self.vault.as_mut() else { return };
        let _ = vault.reload();
        let made = vault.new_folder(&rel, "Nova pasta").and_then(|name| vault.save().map(|_| name));
        match made {
            Ok(name) => {
                let path = path_of(&vault::join(&rel, &name));
                self.rename_after = Some(path.clone());
                self.select_after = Some(HashSet::from([path.clone()]));
                self.focus_after = Some(path);
                self.reload();
            }
            Err(e) => self.show_message(&e.to_string(), true),
        }
    }

    pub(super) fn private_rename(&mut self, path: &str, name: &str) {
        let (Some(rel), Some(vault)) = (rel_of(path), self.vault.as_mut()) else { return };
        let _ = vault.reload();
        match vault.rename(&rel, name).and_then(|_| vault.save()) {
            Ok(()) => {
                let parent = rel.rfind('\\').map(|i| rel[..i].to_string()).unwrap_or_default();
                let new_path = path_of(&vault::join(&parent, name.trim()));
                self.select_after = Some(HashSet::from([new_path.clone()]));
                self.focus_after = Some(new_path);
                self.reload();
            }
            Err(e) => {
                let _ = vault.reload();
                self.show_message(&e.to_string(), true);
            }
        }
    }

    pub(super) fn private_delete(&mut self, paths: Vec<String>) {
        if paths.is_empty() || self.vault.is_none() {
            return;
        }
        let what = if paths.len() == 1 {
            format!("“{}”", Path::new(&paths[0]).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        } else {
            format!("{} itens", paths.len())
        };
        let title = format!("Excluir {what} da pasta privativa?");
        let detail = if paths.len() > 1 { names_list(&paths, 6) } else { String::new() };
        let data = dialog(&title, "É apagado de vez: não vai para a Lixeira e não dá para desfazer.", &detail, "trash", true, &["Cancelar", "Excluir"], 1, "");
        self.ask(Ask::PrivateDelete(paths), data);
    }

    pub(super) fn private_delete_now(&mut self, paths: Vec<String>) {
        let Some(vault) = self.vault.as_mut() else { return };
        let _ = vault.reload();
        let ids: Vec<String> = paths.iter().filter_map(|p| rel_of(p)).flat_map(|rel| vault.remove(&rel)).collect();
        match vault.save() {
            Ok(()) => {
                vault.sealer().discard(&ids);
                self.show_message(&format!("{} da pasta privativa.", noun(paths.len(), "item excluído", "itens excluídos")), false);
            }
            Err(e) => {
                let _ = vault.reload();
                self.show_message(&format!("Não deu para excluir: {e}"), true);
            }
        }
        if self.in_private() {
            self.reload();
        }
    }

    pub fn private_add(&mut self) {
        let rel = self.private_rel();
        self.shell.pick(self.hwnd, "Guardar na pasta privativa", false, true, PICK_ADD, vec![rel]);
    }

    pub fn private_lock_button(&mut self) {
        self.lock_private(None);
    }

    // ------------------------------------------------------------------ menus e respostas

    pub(super) fn private_menu(&mut self, screen: (i32, i32)) {
        let items = self.selected_paths();
        if items.is_empty() {
            return;
        }
        let single = items.len() == 1;
        let single_dir = single && self.selected_rows().first().is_some_and(|&r| self.entry(r).is_dir);
        let bar = vec![Item::new(X_RENAME, "Renomear", "rename").enabled(single), Item::new(X_DELETE, "Excluir", "trash").danger()];
        let mut list = vec![Item::new(X_OPEN, "Abrir", "open").hint("Enter")];
        if single_dir {
            list.push(Item::new(X_NEW_TAB, "Abrir em nova aba", "tab-plus"));
        }
        list.extend([
            Item::sep(),
            Item::new(X_RESTORE, "Restaurar (tirar da pasta privativa)", "restore"),
            Item::new(X_SAVE, "Salvar uma cópia em…", "download"),
        ]);
        self.show_menu(OpenMenu::new(items, screen).bar(bar).list(list));
    }

    pub(super) fn private_background_menu(&mut self, screen: (i32, i32)) {
        if self.vault.is_none() {
            return;
        }
        let bar = vec![Item::new(X_NEW_FOLDER, "Pasta", "new-folder"), Item::new(X_ADD, "Adicionar", "plus")];
        let list = vec![Item::new(X_PASSWORD, "Trocar a senha…", "lock"), Item::new(X_LOCK, "Bloquear agora", "lock")];
        self.show_menu(OpenMenu::new(Vec::new(), screen).bar(bar).list(list));
    }

    pub(super) fn private_side_menu(&mut self, screen: (i32, i32)) {
        let mut list = vec![Item::new(X_NEW_TAB, "Abrir em nova aba", "tab-plus")];
        if self.vault.is_some() {
            list.extend([Item::sep(), Item::new(X_PASSWORD, "Trocar a senha…", "lock"), Item::new(X_LOCK, "Bloquear agora", "lock")]);
        }
        self.show_menu(OpenMenu::new(vec![PRIVATE.to_string()], screen).list(list));
    }

    /// Itens de menu da pasta privativa. `false`: não era dela.
    pub(super) fn private_extra(&mut self, id: u32, items: Vec<String>) -> bool {
        self.vault_touch = Instant::now();
        match id {
            X_TO_PRIVATE => self.private_import(items, String::new()),
            X_OPEN => {
                let rows: Vec<usize> = items.iter().filter_map(|p| self.row_of(p)).collect();
                self.private_open_rows(&rows);
            }
            X_NEW_TAB => {
                for path in &items {
                    self.new_tab(path, false);
                }
            }
            X_RESTORE => self.private_export(items, None, true),
            X_SAVE => self.shell.pick(self.hwnd, "Salvar uma cópia em", true, false, PICK_SAVE, items),
            X_RENAME => {
                if let Some(row) = items.first().and_then(|p| self.row_of(p)) {
                    self.start_rename_at(row);
                }
            }
            X_DELETE => self.private_delete(items),
            X_NEW_FOLDER => self.private_new_folder(),
            X_ADD => self.private_add(),
            X_LOCK => self.lock_private(None),
            X_PASSWORD => {
                self.changing_password = true;
                if !self.in_private() {
                    self.navigate(PRIVATE);
                }
                self.sync_lock();
            }
            _ => return false,
        }
        true
    }

    pub(super) fn private_picked(&mut self, tag: u32, paths: Vec<String>, items: Vec<String>) {
        match tag {
            PICK_ADD => {
                let rel = items.into_iter().next().unwrap_or_default();
                self.private_import(paths, rel);
            }
            PICK_SAVE => {
                if let Some(folder) = paths.into_iter().next() {
                    self.private_export(items, Some(folder), false);
                }
            }
            _ => {}
        }
    }

    /// Visualização sem tocar no disco: dados do índice e o começo de arquivos de texto.
    pub(super) fn private_preview(&mut self, e: &Entry, is_text: bool) {
        let (Some(rel), Some(vault)) = (rel_of(&e.path), &self.vault) else { return };
        if e.is_dir {
            let n = vault.children(&rel).len();
            let extra = if n == 1 { "1 item dentro".to_string() } else { format!("{n} itens dentro") };
            if let Some(ui) = self.ui() {
                let mut preview = ui.get_preview();
                preview.info = format!("{}\n{extra}", preview.info).into();
                ui.set_preview(preview);
            }
            return;
        }
        let Some(item) = vault.get(&rel).cloned() else { return };
        if let Some(ui) = self.ui() {
            let mut preview = ui.get_preview();
            if !item.origin.is_empty() {
                preview.info = format!("{}\nVeio de: {}", preview.info, item.origin).into();
            }
            ui.set_preview(preview);
        }
        if !is_text {
            return;
        }
        let sealer = vault.sealer();
        let path = e.path.clone();
        std::thread::spawn(move || {
            let Ok(head) = sealer.read_head(&item.id, 6000) else { return };
            let content = String::from_utf8_lossy(&head).replace('\r', "").replace('\t', "    ");
            let text = content.lines().take(80).collect::<Vec<_>>().join("\n");
            post(move |app| {
                if app.preview_path.as_deref() != Some(path.as_str()) {
                    return;
                }
                if let Some(ui) = app.ui() {
                    let mut preview = ui.get_preview();
                    preview.text = text.into();
                    ui.set_preview(preview);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_paths() {
        assert_eq!(rel_of("ventude:privado"), Some(String::new()));
        assert_eq!(rel_of("Ventude:Privado\\Fotos\\a.jpg"), Some("Fotos\\a.jpg".into()));
        assert_eq!(rel_of("ventude:privado\\"), Some(String::new()));
        assert_eq!(rel_of("ventude:privadoX"), None);
        assert_eq!(rel_of("C:\\ventude:privado"), None);
        assert_eq!(rel_of("C:"), None);
        assert_eq!(path_of(""), PRIVATE);
        assert_eq!(path_of("a\\b"), "ventude:privado\\a\\b");
        // Os caminhos de mentira passam pelo resto do explorador como pastas comuns.
        assert_eq!(Path::new(&path_of("Fotos")).parent(), Some(Path::new(PRIVATE)));
    }
}
