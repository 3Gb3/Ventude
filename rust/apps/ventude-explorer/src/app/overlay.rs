//! O que antes era do Windows e agora é do Ventude: o menu do botão direito (com ícones, ações
//! rápidas no topo e submenus), as perguntas (excluir, conflito de nomes, esvaziar a Lixeira) e o
//! progresso de copiar/mover/excluir na barra de status. O menu clássico do Windows continua a um
//! clique ("Mais opções do Windows" ou Shift + botão direito), com 7-Zip, VS Code e companhia.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use slint::{ModelRc, SharedString, VecModel};
use ventude_core::fmt;
use ventude_win::fileops::{self, Conflict, Event, Kind, Outcome, Request};
use ventude_win::{dwm, launch};

use super::private;
use super::{App, RECYCLE, Side, View, post};
use crate::{DialogData, MenuEntry};

// Ações dos menus do Ventude (as antigas 0x7001.. e as da pasta privativa continuam valendo).
pub const A_OPEN: u32 = 0x7100;
const A_OPEN_WITH: u32 = 0x7101;
const A_PROPERTIES: u32 = 0x7102;
const A_RUNAS: u32 = 0x7103;
const A_MORE: u32 = 0x7104;
const A_CUT: u32 = 0x7105;
const A_COPY: u32 = 0x7106;
const A_PASTE: u32 = 0x7107;
const A_RENAME: u32 = 0x7108;
const A_DELETE: u32 = 0x7109;
const A_NEW_FOLDER: u32 = 0x710A;
const A_NEW_TEXT: u32 = 0x710B;
const A_REFRESH: u32 = 0x710C;
const A_VIEW_LIST: u32 = 0x710D;
const A_VIEW_GRID: u32 = 0x710E;
const A_HIDDEN: u32 = 0x710F;
const A_PREVIEW: u32 = 0x7110;
const A_SORT: u32 = 0x7111; // ..0x7114: nome, data, tipo, tamanho
const A_SORT_DESC: u32 = 0x7115;
const A_EMPTY_RECYCLE: u32 = 0x7116;
const A_SUB_VIEW: u32 = 0x7120;
const A_SUB_SORT: u32 = 0x7121;
const A_BACK: u32 = 0x71FF;

/// Linha de menu montada no Rust.
#[derive(Clone, Debug)]
pub struct Item {
    id: u32,
    label: String,
    icon: &'static str,
    hint: &'static str,
    kind: i32,
    enabled: bool,
    checked: bool,
    sub: Vec<Item>,
}

impl Item {
    pub fn new(id: u32, label: impl Into<String>, icon: &'static str) -> Self {
        Self { id, label: label.into(), icon, hint: "", kind: 0, enabled: true, checked: false, sub: Vec::new() }
    }

    pub fn sep() -> Self {
        Self { kind: 1, ..Self::new(0, "", "") }
    }

    pub fn hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }

    pub fn danger(mut self) -> Self {
        self.kind = 2;
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }

    fn submenu(id: u32, label: &str, icon: &'static str, sub: Vec<Item>) -> Self {
        Self { kind: 3, sub, ..Self::new(id, label, icon) }
    }

    fn entry(&self) -> MenuEntry {
        MenuEntry {
            id: self.id as i32,
            label: self.label.as_str().into(),
            icon: self.icon.into(),
            hint: self.hint.into(),
            kind: self.kind,
            enabled: self.enabled,
            checked: self.checked,
        }
    }

    fn selectable(&self) -> bool {
        self.kind != 1 && self.enabled
    }
}

/// Menu aberto: em quem as ações valem, onde ele apareceu e o menu do Windows equivalente.
pub struct OpenMenu {
    targets: Vec<String>,
    /// (pasta, itens) para "Mais opções do Windows".
    native: Option<(String, Vec<String>)>,
    screen: (i32, i32),
    bar: Vec<Item>,
    /// Pilha de listas: a de cima é a que aparece (submenus).
    stack: Vec<Vec<Item>>,
    hover: i32,
}

impl OpenMenu {
    pub fn new(targets: Vec<String>, screen: (i32, i32)) -> Self {
        Self { targets, native: None, screen, bar: Vec::new(), stack: vec![Vec::new()], hover: -1 }
    }

    pub fn native(mut self, folder: &str, items: Vec<String>) -> Self {
        self.native = Some((folder.to_string(), items));
        self
    }

    pub fn bar(mut self, bar: Vec<Item>) -> Self {
        self.bar = bar;
        self
    }

    pub fn list(mut self, list: Vec<Item>) -> Self {
        // Sem separadores sobrando nas pontas nem dois seguidos.
        let mut clean: Vec<Item> = Vec::with_capacity(list.len());
        for item in list {
            if item.kind == 1 && clean.last().is_none_or(|l| l.kind == 1) {
                continue;
            }
            clean.push(item);
        }
        while clean.last().is_some_and(|l| l.kind == 1) {
            clean.pop();
        }
        if self.native.is_some() {
            if !clean.is_empty() {
                clean.push(Item::sep());
            }
            clean.push(Item::new(A_MORE, "Mais opções do Windows", "more").hint("Shift+F10"));
        }
        self.stack = vec![clean];
        self
    }

    fn current(&self) -> &[Item] {
        self.stack.last().map(Vec::as_slice).unwrap_or_default()
    }
}

/// Perguntas do Ventude e o que fazer com a resposta.
pub enum Ask {
    Recycle(Vec<String>),
    Delete(Vec<String>),
    Conflict { kind: Kind, sources: Vec<String>, dest: String },
    EmptyRecycle,
    Admin(Request),
    PrivateOriginals(Vec<String>),
    PrivateDelete(Vec<String>),
    /// Só avisa (erros): um botão.
    Notice,
}

/// Operação de arquivos em andamento.
pub struct RunningOp {
    id: u64,
    kind: Kind,
    cancel: Arc<AtomicBool>,
    count: usize,
    progress: f32,
    item: String,
}

fn name_of(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// "• a.txt\n• b.txt\n… e mais 3"
pub fn names_list(paths: &[String], max: usize) -> String {
    let mut lines: Vec<String> = paths.iter().take(max).map(|p| format!("•  {}", name_of(p))).collect();
    if paths.len() > max {
        lines.push(format!("… e mais {}", paths.len() - max));
    }
    lines.join("\n")
}

fn what(paths: &[String]) -> String {
    if paths.len() == 1 { format!("“{}”", name_of(&paths[0])) } else { format!("{} itens", paths.len()) }
}

#[allow(clippy::too_many_arguments)]
pub fn dialog(title: &str, text: &str, detail: &str, icon: &str, danger: bool, buttons: &[&str], primary: usize, check: &str) -> DialogData {
    let buttons: Vec<SharedString> = buttons.iter().map(|b| SharedString::from(*b)).collect();
    DialogData {
        title: title.into(),
        text: text.into(),
        detail: detail.into(),
        icon: icon.into(),
        danger,
        buttons: ModelRc::new(VecModel::from(buttons)),
        primary: primary as i32,
        check: check.into(),
    }
}

const RUNNABLE: &[&str] = &["exe", "bat", "cmd", "msi", "com", "lnk", "ps1", "vbs"];

impl App {
    // ------------------------------------------------------------------ menu

    pub(super) fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub(super) fn show_menu(&mut self, menu: OpenMenu) {
        if menu.bar.is_empty() && menu.current().is_empty() {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let (cx, cy) = dwm::screen_to_client(self.hwnd, menu.screen.0, menu.screen.1);
        let scale = self.scale.max(0.5);
        ui.set_menu_x(cx as f32 / scale);
        ui.set_menu_y(cy as f32 / scale);
        self.menu = Some(menu);
        self.sync_menu();
        ui.set_menu_open(true);
        ui.invoke_focus_list();
    }

    fn sync_menu(&self) {
        let (Some(ui), Some(menu)) = (self.ui(), &self.menu) else { return };
        let bar: Vec<MenuEntry> = if menu.stack.len() > 1 { Vec::new() } else { menu.bar.iter().map(Item::entry).collect() };
        let list: Vec<MenuEntry> = menu.current().iter().map(Item::entry).collect();
        ui.set_menu_bar(ModelRc::new(VecModel::from(bar)));
        ui.set_menu_items(ModelRc::new(VecModel::from(list)));
        ui.set_menu_hover(menu.hover);
    }

    pub fn menu_close(&mut self) {
        self.menu = None;
        if let Some(ui) = self.ui() {
            ui.set_menu_open(false);
        }
    }

    pub fn menu_pick(&mut self, id: i32) {
        let id = id as u32;
        let Some(menu) = self.menu.as_mut() else { return };
        if id == A_BACK {
            if menu.stack.len() > 1 {
                menu.stack.pop();
            }
            menu.hover = -1;
            self.sync_menu();
            return;
        }
        let found = menu.current().iter().chain(menu.bar.iter()).find(|i| i.id == id && i.selectable()).cloned();
        let Some(item) = found else { return };
        if item.kind == 3 {
            let mut sub = vec![Self::back_item(&item.label)];
            sub.extend(item.sub);
            menu.stack.push(sub);
            menu.hover = 1;
            self.sync_menu();
            return;
        }
        let Some(menu) = self.menu.take() else { return };
        if let Some(ui) = self.ui() {
            ui.set_menu_open(false);
        }
        self.run_action(id, menu);
    }

    fn back_item(label: &str) -> Item {
        Item { kind: 4, ..Item::new(A_BACK, label, "") }
    }

    /// Teclado com o menu aberto: setas, Enter, Esc, ← / → nos submenus.
    pub(super) fn menu_key(&mut self, ch: char) -> bool {
        let Some(menu) = self.menu.as_mut() else { return false };
        let list = menu.current();
        let n = list.len() as i32;
        let step = |from: i32, delta: i32| -> i32 {
            let mut i = from;
            for _ in 0..n {
                i = (i + delta).rem_euclid(n.max(1));
                if list.get(i as usize).is_some_and(Item::selectable) {
                    return i;
                }
            }
            from
        };
        match ch {
            '\u{F700}' => menu.hover = step(if menu.hover < 0 { 0 } else { menu.hover }, -1),
            '\u{F701}' => menu.hover = step(if menu.hover < 0 { -1 } else { menu.hover }, 1),
            '\u{F702}' | '\u{8}' if menu.stack.len() > 1 => {
                menu.stack.pop();
                menu.hover = -1;
            }
            '\u{1b}' => {
                if menu.stack.len() > 1 {
                    menu.stack.pop();
                    menu.hover = -1;
                } else {
                    self.menu_close();
                    return true;
                }
            }
            '\n' | ' ' | '\u{F703}' => {
                let picked = list.get(menu.hover.max(0) as usize).filter(|i| i.selectable()).map(|i| (i.id, i.kind));
                if let Some((id, kind)) = picked
                    && (ch != '\u{F703}' || kind == 3)
                {
                    self.menu_pick(id as i32);
                }
                return true;
            }
            _ => return true,
        }
        self.sync_menu();
        true
    }

    fn run_action(&mut self, id: u32, menu: OpenMenu) {
        let OpenMenu { targets, native, screen, .. } = menu;
        let first = targets.first().cloned().unwrap_or_else(|| self.current().to_string());
        match id {
            A_OPEN => {
                let rows: Vec<usize> = targets.iter().filter_map(|p| self.row_of(p)).collect();
                if !rows.is_empty() && rows.len() == targets.len() {
                    self.open_rows(&rows);
                } else {
                    self.navigate(&first);
                }
            }
            A_OPEN_WITH => self.shell.verb(targets, "openas"),
            A_RUNAS => {
                if let Err(e) = launch::run_as_admin(&first, self.hwnd) {
                    self.show_message(&e, true);
                }
            }
            A_PROPERTIES => {
                if targets.len() > 1 {
                    self.shell.verb(targets, "properties");
                } else if let Err(e) = launch::properties(&first, self.hwnd) {
                    self.show_message(&e, true);
                }
            }
            A_MORE => {
                if let Some((folder, items)) = native {
                    self.shell.context_menu(&folder, items, screen, Vec::new(), self.hwnd, false);
                }
            }
            A_CUT => self.cut_selection(),
            A_COPY => self.copy(),
            A_PASTE => self.paste(),
            A_RENAME => {
                if let Some(row) = self.row_of(&first) {
                    self.start_rename_at(row);
                }
            }
            A_DELETE => self.delete(false),
            A_NEW_FOLDER => self.new_folder(),
            A_NEW_TEXT => self.new_text_file(),
            A_REFRESH => self.reload(),
            A_VIEW_LIST => self.set_grid(false),
            A_VIEW_GRID => self.set_grid(true),
            A_HIDDEN => self.toggle_hidden(),
            A_PREVIEW => self.toggle_preview(),
            A_SORT_DESC => self.set_sort(-1),
            id if (A_SORT..A_SORT + 4).contains(&id) => {
                let key = (id - A_SORT) as i32;
                if self.prefs.sort.index() != key {
                    self.set_sort(key);
                }
            }
            A_EMPTY_RECYCLE => self.ask(
                Ask::EmptyRecycle,
                dialog(
                    "Esvaziar a Lixeira?",
                    "Tudo o que está na Lixeira é apagado de vez. Não dá para desfazer.",
                    "",
                    "trash",
                    true,
                    &["Cancelar", "Esvaziar"],
                    1,
                    "",
                ),
            ),
            id => {
                if !self.private_extra(id, targets.clone()) {
                    self.on_extra(id, targets);
                }
            }
        }
    }

    // ------------------------------------------------------------------ menus de cada lugar

    pub(super) fn selection_menu(&mut self, screen: (i32, i32)) {
        let items = self.selected_paths();
        if items.is_empty() {
            return;
        }
        let folder = Path::new(&items[0]).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let single = items.len() == 1;
        let single_dir = single && Path::new(&items[0]).is_dir();
        let any_dir = items.iter().any(|p| Path::new(p).is_dir());
        let home = self.view_kind == View::Home;
        let ext = Path::new(&items[0]).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();

        let bar = vec![
            Item::new(A_CUT, "Recortar", "cut").enabled(!home),
            Item::new(A_COPY, "Copiar", "copy"),
            Item::new(A_RENAME, "Renomear", "rename").enabled(single && !home),
            Item::new(A_DELETE, "Excluir", "trash").danger().enabled(!home),
        ];
        let mut list = vec![Item::new(A_OPEN, "Abrir", "open").hint("Enter")];
        if any_dir {
            list.push(Item::new(super::X_NEW_TAB, "Abrir em nova aba", "tab-plus"));
        }
        if single && !single_dir {
            list.push(Item::new(A_OPEN_WITH, "Abrir com…", "apps"));
            if RUNNABLE.contains(&ext.as_str()) {
                list.push(Item::new(A_RUNAS, "Executar como administrador", "shield"));
            }
        }
        if self.view_kind != View::Folder && single {
            list.push(Item::new(super::X_LOCATION, "Abrir local do arquivo", "folder"));
        }
        if single_dir {
            list.push(Item::sep());
            list.extend(self.folder_items(&items[0]));
        }
        list.push(Item::sep());
        list.push(Item::new(super::X_COPY_PATH, "Copiar como caminho", "copy").hint("Ctrl+Shift+C"));
        list.push(Item::new(private::X_TO_PRIVATE, "Guardar na pasta privativa", "lock"));
        list.push(Item::new(A_PROPERTIES, "Propriedades", "info").hint("Alt+Enter"));
        let menu = OpenMenu::new(items.clone(), screen).native(&folder, items).bar(bar).list(list);
        self.show_menu(menu);
    }

    /// Terminal, editor, Claude Code e fixar (para uma pasta).
    fn folder_items(&self, folder: &str) -> Vec<Item> {
        let mut list = vec![Item::new(super::X_TERMINAL, "Abrir no Terminal", "terminal")];
        if let Some((name, _)) = launch::find_editor() {
            list.push(Item::new(super::X_EDITOR, format!("Abrir no {name}"), "code"));
        }
        list.push(Item::new(super::X_AGENT, "Abrir o Claude Code aqui", "spark"));
        if self.pin_of(folder).is_some() {
            list.push(Item::new(super::X_UNPIN, "Desafixar da lateral", "pin"));
        } else {
            list.push(Item::new(super::X_PIN, "Fixar na lateral", "pin"));
        }
        list
    }

    pub(super) fn folder_background_menu(&mut self, screen: (i32, i32)) {
        let folder = self.current().to_string();
        let can_paste = self.ui().is_some_and(|u| u.get_can_paste());
        let bar = vec![
            Item::new(A_NEW_FOLDER, "Pasta", "new-folder"),
            Item::new(A_NEW_TEXT, "Texto", "file-new"),
            Item::new(A_PASTE, "Colar", "paste").enabled(can_paste),
            Item::new(A_REFRESH, "Atualizar", "refresh"),
        ];
        let mut list = vec![self.view_submenu(), self.sort_submenu(), Item::sep()];
        list.extend(self.folder_items(&folder));
        list.push(Item::sep());
        list.push(Item::new(super::X_COPY_PATH, "Copiar caminho desta pasta", "copy"));
        list.push(Item::new(super::X_WINDOWS, "Abrir no Explorador do Windows", "window"));
        list.push(Item::new(A_PROPERTIES, "Propriedades", "info"));
        let menu = OpenMenu::new(vec![folder.clone()], screen).native(&folder, Vec::new()).bar(bar).list(list);
        self.show_menu(menu);
    }

    fn view_submenu(&self) -> Item {
        let p = &self.prefs;
        Item::submenu(
            A_SUB_VIEW,
            "Exibir",
            if p.grid { "grid" } else { "list" },
            vec![
                Item::new(A_VIEW_LIST, "Lista", "list").checked(!p.grid),
                Item::new(A_VIEW_GRID, "Grade", "grid").checked(p.grid),
                Item::sep(),
                Item::new(A_HIDDEN, "Itens ocultos", "eye").checked(p.hidden).hint("Ctrl+H"),
                Item::new(A_PREVIEW, "Painel de visualização", "panel").checked(p.preview).hint("Alt+P"),
            ],
        )
    }

    fn sort_submenu(&self) -> Item {
        let current = self.prefs.sort.index();
        let mut sub: Vec<Item> = ["Nome", "Data de modificação", "Tipo", "Tamanho"]
            .iter()
            .enumerate()
            .map(|(i, label)| Item::new(A_SORT + i as u32, *label, "").checked(current == i as i32))
            .collect();
        sub.push(Item::sep());
        sub.push(Item::new(A_SORT_DESC, "Decrescente", "").checked(self.prefs.desc));
        Item::submenu(A_SUB_SORT, "Ordenar por", "sort", sub)
    }

    /// Pasta da lateral, do Acesso rápido ou disco.
    pub(super) fn place_menu(&mut self, path: &str, screen: (i32, i32)) {
        let parent = Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut list = vec![Item::new(A_OPEN, "Abrir", "open"), Item::new(super::X_NEW_TAB, "Abrir em nova aba", "tab-plus"), Item::sep()];
        list.extend(self.folder_items(path));
        list.push(Item::sep());
        list.push(Item::new(super::X_COPY_PATH, "Copiar caminho", "copy"));
        list.push(Item::new(A_PROPERTIES, "Propriedades", "info"));
        let menu = OpenMenu::new(vec![path.to_string()], screen).native(&parent, vec![path.to_string()]).list(list);
        self.show_menu(menu);
    }

    pub(super) fn recycle_menu(&mut self, screen: (i32, i32)) {
        let list = vec![
            Item::new(A_OPEN, "Abrir", "open"),
            Item::new(super::X_NEW_TAB, "Abrir em nova aba", "tab-plus"),
            Item::sep(),
            Item::new(A_EMPTY_RECYCLE, "Esvaziar a Lixeira", "trash").danger(),
        ];
        let menu = OpenMenu::new(vec![RECYCLE.to_string()], screen).native("", vec![RECYCLE.to_string()]).list(list);
        self.show_menu(menu);
    }

    pub(super) fn side_item_menu(&mut self, side: Side, screen: (i32, i32)) {
        match side {
            Side::Recycle => self.recycle_menu(screen),
            Side::Private => self.private_side_menu(screen),
            item => {
                if let Some(path) = item.path().map(str::to_string) {
                    self.place_menu(&path, screen);
                }
            }
        }
    }

    // ------------------------------------------------------------------ perguntas

    pub(super) fn ask(&mut self, ask: Ask, data: DialogData) {
        self.menu_close();
        let Some(ui) = self.ui() else { return };
        ui.set_dialog(data);
        ui.set_dialog_checked(false);
        ui.set_dialog_open(true);
        ui.invoke_focus_list();
        self.asking = Some(ask);
    }

    pub(super) fn dialog_open(&self) -> bool {
        self.asking.is_some()
    }

    pub(super) fn dialog_key(&mut self, ch: char) -> bool {
        let Some(ui) = self.ui() else { return false };
        match ch {
            '\u{1b}' => self.dialog_choose(0),
            '\n' => self.dialog_choose(ui.get_dialog().primary),
            _ => {}
        }
        true
    }

    pub fn dialog_choose(&mut self, index: i32) {
        let Some(ask) = self.asking.take() else { return };
        let checked = self.ui().is_some_and(|u| u.get_dialog_checked());
        if let Some(ui) = self.ui() {
            ui.set_dialog_open(false);
            ui.invoke_focus_list();
        }
        let yes = index > 0;
        match ask {
            Ask::Recycle(items) if yes => {
                if checked {
                    self.prefs.confirm_recycle = false;
                    self.save_prefs();
                }
                self.start_op(Kind::Recycle, items, String::new(), Conflict::Replace);
            }
            Ask::Delete(items) if yes => self.start_op(Kind::Delete, items, String::new(), Conflict::Replace),
            Ask::Conflict { kind, sources, dest } if yes => {
                // 1 Pular, 2 Manter os dois, 3 Substituir
                match index {
                    1 => {
                        let taken: HashSet<String> = fileops::collisions(&sources, &dest).into_iter().map(|n| n.to_lowercase()).collect();
                        let rest: Vec<String> = sources.into_iter().filter(|s| !taken.contains(&name_of(s).to_lowercase())).collect();
                        if rest.is_empty() {
                            self.show_message("Nada para copiar: todos já existiam.", false);
                        } else {
                            self.start_op(kind, rest, dest, Conflict::KeepBoth);
                        }
                    }
                    2 => self.start_op(kind, sources, dest, Conflict::KeepBoth),
                    _ => self.start_op(kind, sources, dest, Conflict::Replace),
                }
            }
            Ask::EmptyRecycle if yes => {
                let hwnd = self.hwnd;
                std::thread::spawn(move || {
                    let result = fileops::empty_recycle_bin(hwnd);
                    post(move |app| match result {
                        Ok(()) => {
                            app.show_message("Lixeira esvaziada.", false);
                            if app.current() == RECYCLE {
                                app.reload();
                            }
                        }
                        Err(e) => app.show_message(&format!("Não deu para esvaziar a Lixeira: {e}"), true),
                    });
                });
            }
            Ask::Admin(request) if yes => self.start_request(Request { windows_ui: true, conflict: Conflict::Windows, ..request }),
            Ask::PrivateOriginals(items) if yes => self.delete_originals(items),
            Ask::PrivateDelete(items) if yes => self.private_delete_now(items),
            _ => {}
        }
    }

    // ------------------------------------------------------------------ excluir, copiar, mover

    /// Del / Shift+Del na seleção (fora da pasta privativa).
    pub(super) fn confirm_delete(&mut self, items: Vec<String>, permanent: bool) {
        if items.is_empty() {
            return;
        }
        let size: u64 = items.iter().filter_map(|p| self.row_of(p)).map(|r| self.entry(r).size).sum();
        let size = if size > 0 { format!(" ({})", fmt::size(size)) } else { String::new() };
        let detail = if items.len() > 1 { names_list(&items, 6) } else { String::new() };
        if permanent {
            let title = format!("Excluir {} permanentemente?", what(&items));
            let text = format!("Não vai para a Lixeira e não dá para desfazer{size}.");
            self.ask(Ask::Delete(items), dialog(&title, &text, &detail, "trash", true, &["Cancelar", "Excluir"], 1, ""));
        } else if self.prefs.confirm_recycle {
            let title = format!("Mover {} para a Lixeira?", what(&items));
            let text = format!("Dá para recuperar pela Lixeira{size}. Shift+Del exclui de vez.");
            let data = dialog(&title, &text, &detail, "trash", false, &["Cancelar", "Mover para a Lixeira"], 1, "Não perguntar de novo");
            self.ask(Ask::Recycle(items), data);
        } else {
            self.start_op(Kind::Recycle, items, String::new(), Conflict::Replace);
        }
    }

    /// Copiar ou mover para `dest`, perguntando antes se algum nome já existe lá.
    pub(super) fn transfer(&mut self, sources: Vec<String>, dest: String, moving: bool) {
        let sources: Vec<String> = sources.into_iter().filter(|s| !dest.eq_ignore_ascii_case(s)).collect();
        if sources.is_empty() {
            return;
        }
        // Pasta para dentro dela mesma.
        if sources.iter().any(|s| {
            let (d, s) = (dest.to_lowercase(), s.to_lowercase());
            d.starts_with(&s) && d[s.len()..].starts_with('\\')
        }) {
            self.show_message("Não dá para pôr uma pasta dentro dela mesma.", true);
            return;
        }
        let kind = if moving { Kind::Move } else { Kind::Copy };
        let taken = fileops::collisions(&sources, &dest);
        if taken.is_empty() {
            self.start_op(kind, sources, dest, Conflict::KeepBoth);
            return;
        }
        let place = self.display_name(&dest);
        let title = if taken.len() == 1 {
            format!("“{}” já existe em {place}", taken[0])
        } else {
            format!("{} itens já existem em {place}", taken.len())
        };
        let text = "Substituir troca os de lá pelos novos (pastas são mescladas). Manter os dois guarda a cópia com outro nome.";
        let mut lines: Vec<String> = taken.iter().take(6).map(|n| format!("•  {n}")).collect();
        if taken.len() > 6 {
            lines.push(format!("… e mais {}", taken.len() - 6));
        }
        let detail = if taken.len() > 1 { lines.join("\n") } else { String::new() };
        let data = dialog(&title, text, &detail, "copy", false, &["Cancelar", "Pular", "Manter os dois", "Substituir"], 2, "");
        self.ask(Ask::Conflict { kind, sources, dest }, data);
    }

    pub(super) fn start_op(&mut self, kind: Kind, sources: Vec<String>, dest: String, conflict: Conflict) {
        self.start_request(Request { kind, sources, dest, conflict, windows_ui: false, owner: self.hwnd });
    }

    fn start_request(&mut self, request: Request) {
        if request.sources.is_empty() {
            return;
        }
        self.op_seq += 1;
        let id = self.op_seq;
        let (kind, count) = (request.kind, request.sources.len());
        let cancel = fileops::start(id, request, move |event| post(move |app| app.on_op_event(event)));
        self.ops.push(RunningOp { id, kind, cancel, count, progress: 0.0, item: String::new() });
        self.sync_ops();
    }

    fn on_op_event(&mut self, event: Event) {
        match event {
            Event::Progress(id, done, total, item) => {
                if let Some(op) = self.ops.iter_mut().find(|o| o.id == id) {
                    op.progress = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                    op.item = item;
                }
                self.sync_ops();
            }
            Event::Finished(outcome) => {
                self.ops.retain(|o| o.id != outcome.id);
                self.sync_ops();
                self.op_finished(outcome);
            }
        }
    }

    fn sync_ops(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(op) = self.ops.first() else {
            ui.set_op_active(false);
            return;
        };
        let verb = match op.kind {
            Kind::Copy => "Copiando",
            Kind::Move => "Movendo",
            Kind::Recycle => "Para a Lixeira",
            Kind::Delete => "Excluindo",
        };
        let what = if op.item.is_empty() { format!("{} {}", op.count, if op.count == 1 { "item" } else { "itens" }) } else { op.item.clone() };
        let more = if self.ops.len() > 1 { format!(" (+{})", self.ops.len() - 1) } else { String::new() };
        ui.set_op_text(format!("{verb}: {what}{more}").into());
        ui.set_op_progress(op.progress);
        ui.set_op_active(true);
    }

    pub fn op_cancel(&mut self) {
        if let Some(op) = self.ops.first() {
            op.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn op_finished(&mut self, outcome: Outcome) {
        let request = &outcome.request;
        self.dirty_at = Some(Instant::now());
        if request.kind == Kind::Move || request.kind == Kind::Copy {
            self.set_cut(HashSet::new());
        }
        if outcome.aborted {
            self.show_message("Operação cancelada.", false);
            return;
        }
        if !outcome.denied.is_empty() {
            let title = "Precisa de permissão de administrador";
            let text = "O Windows não deixou mexer nestes itens sem permissão. Tentar de novo pedindo a permissão?";
            let detail = names_list(&outcome.denied, 6);
            let retry = Request { sources: outcome.denied.clone(), ..request.clone() };
            self.ask(Ask::Admin(retry), dialog(title, text, &detail, "shield", false, &["Agora não", "Tentar como administrador"], 1, ""));
            return;
        }
        if !outcome.failed.is_empty() {
            let verb = match request.kind {
                Kind::Copy => "copiar",
                Kind::Move => "mover",
                Kind::Recycle | Kind::Delete => "excluir",
            };
            let n = outcome.failed.len();
            let title = if n == 1 { format!("Não deu para {verb} um item") } else { format!("Não deu para {verb} {n} itens") };
            let detail: Vec<String> = outcome
                .failed
                .iter()
                .take(5)
                .map(|(p, why)| if p.is_empty() { why.clone() } else { format!("•  {}: {why}", name_of(p)) })
                .collect();
            let more = if n > 5 { format!("\n… e mais {}", n - 5) } else { String::new() };
            let text = if outcome.done > 0 { "O resto deu certo." } else { "" };
            self.ask(Ask::Notice, dialog(&title, text, &(detail.join("\n") + &more), "alert", true, &["OK"], 0, ""));
            return;
        }
        let n = request.sources.len();
        let items = if n == 1 { format!("“{}”", name_of(&request.sources[0])) } else { format!("{n} itens") };
        let text = match request.kind {
            Kind::Copy => format!("{items} copiado{} para {}.", if n == 1 { "" } else { "s" }, self.display_name(&request.dest)),
            Kind::Move => format!("{items} movido{} para {}.", if n == 1 { "" } else { "s" }, self.display_name(&request.dest)),
            Kind::Recycle => format!("{items} na Lixeira."),
            Kind::Delete => format!("{items} excluído{} de vez.", if n == 1 { "" } else { "s" }),
        };
        self.show_message(&text, false);
    }

    /// "Novo documento de texto.txt" na pasta atual, já renomeando.
    fn new_text_file(&mut self) {
        if !self.real_folder() {
            return;
        }
        let folder = self.current().to_string();
        let name = ventude_win::shell::unique_name(&folder, "Novo documento de texto.txt");
        let path = Path::new(&folder).join(&name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => {
                let full = path.to_string_lossy().into_owned();
                self.rename_after = Some(full.clone());
                self.select_after = Some(HashSet::from([full.clone()]));
                self.focus_after = Some(full);
                self.reload();
            }
            Err(e) => self.show_message(&format!("Não deu para criar o arquivo: {e}"), true),
        }
    }

    /// Fecha o menu se a janela perdeu o foco (como os menus do Windows).
    pub(super) fn overlay_tick(&mut self) {
        if self.menu.is_some() && self.hwnd != 0 && !dwm::is_foreground(self.hwnd) {
            self.menu_close();
        }
    }
}
