//! O explorador: abas, histórico, seleção, ícones sob demanda, teclado, menus e arrastar e soltar.
//! Vive na thread da janela; o trabalho pesado (ler pastas, ícones, operações do Shell) roda em
//! outras threads e volta por [`post`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use notify::Watcher;
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use ventude_core::fmt;
use ventude_core::store::Pin;
use ventude_win::folders::{Drive, Known};
use ventude_win::icons::{IconWorker, Mode, Request};
use ventude_win::shell::{Extra, Shell, ShellEvent};
use ventude_win::{ComApartment, clipboard, dwm, launch};

use crate::listing::{self, Entry, SortKey};
use crate::prefs::Prefs;
use crate::{Crumb, FileRow, MainWindow, Preview, SideItem, TabData, Tile};

mod overlay;
mod private;
pub use private::PRIVATE;

pub const RECYCLE: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

// Itens do Ventude no menu de contexto.
const X_NEW_TAB: u32 = 0x7001;
const X_TERMINAL: u32 = 0x7002;
const X_EDITOR: u32 = 0x7003;
const X_AGENT: u32 = 0x7004;
const X_COPY_PATH: u32 = 0x7005;
const X_PIN: u32 = 0x7006;
const X_UNPIN: u32 = 0x7007;
const X_WINDOWS: u32 = 0x7008;
const X_LOCATION: u32 = 0x7009;

/// Ícone próprio por arquivo (não pela extensão).
const PER_PATH: [&str; 11] = ["exe", "lnk", "ico", "url", "msi", "scr", "cur", "ani", "appref-ms", "website", "cpl"];
/// Têm miniatura na grade.
const THUMBS: [&str; 34] = [
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "avif", "jfif", "mp4", "mkv", "mov", "avi", "wmv", "webm",
    "m4v", "pdf", "psd", "svg", "mp3", "m4a", "flac", "wma", "3gp", "mpg", "mpeg", "raw", "cr2", "nef", "arw", "dng",
];
const TEXTS: [&str; 46] = [
    "txt", "md", "log", "json", "js", "mjs", "ts", "tsx", "jsx", "py", "rs", "toml", "yaml", "yml", "ini", "cfg", "conf", "xml", "html",
    "htm", "css", "scss", "c", "h", "cpp", "hpp", "cs", "java", "go", "rb", "php", "sh", "ps1", "bat", "cmd", "sql", "csv", "tsv", "env",
    "gitignore", "lua", "kt", "swift", "dart", "vue", "svelte",
];
const IMAGES: [&str; 8] = ["jpg", "jpeg", "png", "gif", "bmp", "webp", "tif", "tiff"];
/// Miniaturas guardadas antes de soltar as que estão longe da tela.
const MAX_PER_PATH: usize = 1200;

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

pub fn install(app: App) {
    APP.with(|a| *a.borrow_mut() = Some(Rc::new(RefCell::new(app))));
}

/// Roda `f` com o app (na thread da janela). Se o app já estiver em uso (uma chamada dentro de
/// outra), roda logo depois.
pub fn with_app(f: impl FnOnce(&mut App) + 'static) {
    let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
    let Ok(mut guard) = app.try_borrow_mut() else {
        slint::Timer::single_shot(Duration::ZERO, move || with_app(f));
        return;
    };
    f(&mut guard);
}

/// Como [`with_app`], devolvendo um valor (ou `None` se o app estiver ocupado).
pub fn with_app_ret<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let app = APP.with(|a| a.borrow().clone())?;
    let mut guard = app.try_borrow_mut().ok()?;
    Some(f(&mut guard))
}

/// De qualquer thread: roda `f` no app, na thread da janela.
pub fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Folder,
    Home,
    Search,
    /// Pasta privativa (itens do índice cifrado, não do disco).
    Private,
}

#[derive(Clone, Debug, Default)]
pub struct Tab {
    pub path: String,
    back: Vec<String>,
    forward: Vec<String>,
    selected: HashSet<String>,
    focus: Option<String>,
}

impl Tab {
    pub fn new(path: &str) -> Self {
        Self { path: path.to_string(), ..Default::default() }
    }
}

#[derive(Clone, Debug)]
enum Side {
    Header,
    Home,
    Folder(String),
    Pin(String),
    Drive(String),
    Private,
    Recycle,
}

impl Side {
    fn path(&self) -> Option<&str> {
        match self {
            Side::Folder(p) | Side::Pin(p) | Side::Drive(p) => Some(p),
            Side::Private => Some(PRIVATE),
            _ => None,
        }
    }
}

struct Icons {
    images: HashMap<String, Image>,
    pending: HashSet<String>,
    worker: IconWorker,
    per_path: usize,
}

impl Icons {
    fn get(&self, key: &str) -> Image {
        self.images.get(key).cloned().unwrap_or_default()
    }

    fn want(&mut self, key: &str, target: &str, size: u32, mode: Mode) {
        if self.images.contains_key(key) || !self.pending.insert(key.to_string()) {
            return;
        }
        self.worker.request(Request { key: key.to_string(), target: target.to_string(), size, mode });
    }

    /// Pedidos que ainda não saíram ficam para trás (troca de pasta).
    fn forget_queue(&mut self) {
        self.worker.clear();
        self.pending.clear();
    }
}

pub struct App {
    ui: slint::Weak<MainWindow>,
    pub hwnd: isize,
    ui_thread: u32,
    store: Option<ventude_core::Store>,
    pub prefs: Prefs,
    shell: Shell,
    icons: Icons,
    pub tabs: Vec<Tab>,
    pub active: usize,
    view_kind: View,
    entries: Vec<Entry>,
    view: Vec<usize>,
    sel: Vec<bool>,
    cursor: Option<usize>,
    anchor: Option<usize>,
    filter: String,
    files: Rc<VecModel<FileRow>>,
    row_keys: Vec<String>,
    key_rows: HashMap<String, Vec<usize>>,
    error: Option<String>,
    generation: u64,
    search_generation: Arc<AtomicU64>,
    searching: bool,
    select_after: Option<HashSet<String>>,
    focus_after: Option<String>,
    rename_after: Option<String>,
    index_after: Option<usize>,
    deferred_click: Option<usize>,
    renaming: Option<usize>,
    dragging: bool,
    cut: HashSet<String>,
    type_ahead: (String, Instant),
    dirty_at: Option<Instant>,
    watcher: Option<notify::RecommendedWatcher>,
    watched: Option<String>,
    side: Vec<Side>,
    side_model: Rc<VecModel<SideItem>>,
    tiles: Vec<String>,
    tile_model: Rc<VecModel<Tile>>,
    tab_model: Rc<VecModel<TabData>>,
    crumbs: Vec<String>,
    message_until: Option<Instant>,
    last_range: (i32, i32),
    preview_path: Option<String>,
    preview_due: Option<Instant>,
    known: Vec<Known>,
    drives: Vec<Drive>,
    pins: Vec<Pin>,
    names: HashMap<String, String>,
    pub scale: f32,
    ticks: u64,
    // pasta privativa
    vault: Option<ventude_core::vault::Unlocked>,
    /// Senha sendo conferida (o Argon2 leva meio segundo).
    vault_busy: bool,
    /// Cifrando ou restaurando em segundo plano (não tranca no meio).
    vault_jobs: usize,
    vault_touch: Instant,
    changing_password: bool,
    /// Arquivos soltos com ela trancada: guardados depois da senha.
    pending_import: Option<(Vec<String>, String)>,
    /// Cópias decifradas abertas por esta janela.
    temp_dir: Option<PathBuf>,
    // menu, perguntas e operações do Ventude
    menu: Option<overlay::OpenMenu>,
    asking: Option<overlay::Ask>,
    ops: Vec<overlay::RunningOp>,
    op_seq: u64,
}

impl App {
    pub fn new(ui: &MainWindow, store: Option<ventude_core::Store>, prefs: Prefs, tabs: Vec<Tab>, active: usize) -> Self {
        let worker = IconWorker::spawn(|req, image| {
            let buffer = image.map(|img| SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&img.pixels, img.width, img.height));
            post(move |app| app.icon_ready(req, buffer));
        });
        let shell = Shell::spawn(|event| post(move |app| app.on_shell(event)));
        let files = Rc::new(VecModel::<FileRow>::default());
        let side_model = Rc::new(VecModel::<SideItem>::default());
        let tile_model = Rc::new(VecModel::<Tile>::default());
        let tab_model = Rc::new(VecModel::<TabData>::default());
        ui.set_files(ModelRc::from(files.clone()));
        ui.set_side(ModelRc::from(side_model.clone()));
        ui.set_tiles(ModelRc::from(tile_model.clone()));
        ui.set_tabs(ModelRc::from(tab_model.clone()));
        ui.set_grid(prefs.grid);
        ui.set_show_hidden(prefs.hidden);
        ui.set_preview_visible(prefs.preview);
        ui.set_sort_key(prefs.sort.index());
        ui.set_sort_desc(prefs.desc);
        ui.set_sidebar_width(prefs.sidebar);
        let active = active.min(tabs.len().saturating_sub(1));
        Self {
            ui: ui.as_weak(),
            hwnd: 0,
            ui_thread: ventude_win::shell::current_thread(),
            store,
            prefs,
            shell,
            icons: Icons { images: HashMap::new(), pending: HashSet::new(), worker, per_path: 0 },
            tabs: if tabs.is_empty() { vec![Tab::new("")] } else { tabs },
            active,
            view_kind: View::Home,
            entries: Vec::new(),
            view: Vec::new(),
            sel: Vec::new(),
            cursor: None,
            anchor: None,
            filter: String::new(),
            files,
            row_keys: Vec::new(),
            key_rows: HashMap::new(),
            error: None,
            generation: 0,
            search_generation: Arc::new(AtomicU64::new(0)),
            searching: false,
            select_after: None,
            focus_after: None,
            rename_after: None,
            index_after: None,
            deferred_click: None,
            renaming: None,
            dragging: false,
            cut: HashSet::new(),
            type_ahead: (String::new(), Instant::now()),
            dirty_at: None,
            watcher: None,
            watched: None,
            side: Vec::new(),
            side_model,
            tiles: Vec::new(),
            tile_model,
            tab_model,
            crumbs: Vec::new(),
            message_until: None,
            last_range: (-1, -1),
            preview_path: None,
            preview_due: None,
            known: ventude_win::folders::known_folders(),
            drives: Vec::new(),
            pins: Vec::new(),
            names: HashMap::new(),
            scale: 1.0,
            ticks: 0,
            vault: None,
            vault_busy: false,
            vault_jobs: 0,
            vault_touch: Instant::now(),
            changing_password: false,
            pending_import: None,
            temp_dir: None,
            menu: None,
            asking: None,
            ops: Vec::new(),
            op_seq: 0,
        }
    }

    fn ui(&self) -> Option<MainWindow> {
        self.ui.upgrade()
    }

    pub fn current(&self) -> &str {
        &self.tabs[self.active].path
    }

    fn real_folder(&self) -> bool {
        self.view_kind == View::Folder && !self.current().is_empty()
    }

    // ------------------------------------------------------------------ início

    pub fn start(&mut self) {
        std::thread::spawn(private::clean_stale_temp);
        self.refresh_pins();
        self.refresh_drives();
        self.rebuild_side();
        self.rebuild_tabs();
        let path = self.current().to_string();
        self.load(&path, false);
    }

    pub fn save_prefs(&mut self) {
        self.prefs.tabs = self.tabs.iter().map(|t| t.path.clone()).collect();
        self.prefs.active = self.active;
        self.prefs.save(self.store.as_ref());
    }

    // ------------------------------------------------------------------ navegação

    fn display_name(&mut self, path: &str) -> String {
        if let Some(rel) = private::rel_of(path) {
            return if rel.is_empty() { private::LABEL.to_string() } else { rel.rsplit('\\').next().unwrap_or_default().to_string() };
        }
        if let Some(name) = self.names.get(path) {
            return name.clone();
        }
        let name = ventude_win::folders::display_name(path).unwrap_or_else(|| {
            Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
        });
        self.names.insert(path.to_string(), name.clone());
        name
    }

    fn normalize(path: &str) -> String {
        let trimmed = path.trim().trim_matches('"');
        if trimmed.is_empty() {
            return String::new();
        }
        let mut p = trimmed.replace('/', "\\");
        if let Some(rel) = private::rel_of(&p) {
            return private::path_of(&rel);
        }
        // "C:" -> "C:\"
        if p.len() == 2 && p.ends_with(':') {
            p.push('\\');
        }
        while p.len() > 3 && p.ends_with('\\') {
            p.pop();
        }
        p
    }

    /// Vai para `path` na aba atual ("" = Início). Um arquivo abre a pasta dele, selecionado.
    pub fn navigate(&mut self, path: &str) {
        let path = Self::normalize(path);
        if path.to_lowercase().starts_with("shell:") || path.starts_with("::") {
            self.open_external(path);
            return;
        }
        if !path.is_empty() && Path::new(&path).is_file() {
            let parent = Path::new(&path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            self.select_after = Some(HashSet::from([path.clone()]));
            self.focus_after = Some(path);
            self.go(&parent, true);
            return;
        }
        self.go(&path, true);
    }

    fn go(&mut self, path: &str, history: bool) {
        self.finish_rename(false);
        let tab = &mut self.tabs[self.active];
        if history && !tab.path.eq_ignore_ascii_case(path) {
            let old = std::mem::replace(&mut tab.path, path.to_string());
            tab.back.push(old);
            tab.forward.clear();
        } else {
            tab.path = path.to_string();
        }
        self.filter.clear();
        if let Some(ui) = self.ui() {
            ui.set_search_text(SharedString::new());
        }
        self.load(path, false);
    }

    pub fn back(&mut self) {
        let tab = &mut self.tabs[self.active];
        let Some(prev) = tab.back.pop() else { return };
        let here = std::mem::replace(&mut tab.path, prev.clone());
        tab.forward.push(here.clone());
        self.select_after = Some(HashSet::from([here.clone()]));
        self.focus_after = Some(here);
        self.go(&prev, false);
    }

    pub fn forward(&mut self) {
        let tab = &mut self.tabs[self.active];
        let Some(next) = tab.forward.pop() else { return };
        let here = std::mem::replace(&mut tab.path, next.clone());
        tab.back.push(here);
        self.go(&next, false);
    }

    pub fn up(&mut self) {
        let here = self.current().to_string();
        if here.is_empty() {
            return;
        }
        let parent = Path::new(&here).parent().map(|p| p.to_string_lossy().into_owned());
        let target = parent.unwrap_or_default();
        self.select_after = Some(HashSet::from([here.clone()]));
        self.focus_after = Some(here);
        self.navigate(if target.is_empty() { "" } else { &target });
    }

    /// Lê a pasta numa thread. `soft`: mesma pasta de novo (mantém seleção e rolagem).
    fn load(&mut self, path: &str, soft: bool) {
        self.generation += 1;
        self.search_generation.fetch_add(1, Ordering::Relaxed);
        self.searching = false;
        let generation = self.generation;
        let path = path.to_string();
        if !soft {
            self.icons.forget_queue();
            self.preview_path = None;
        }
        if let Some(rel) = private::rel_of(&path) {
            let result = self.private_entries(&rel);
            self.on_listing(generation, View::Private, result, soft);
            return;
        }
        if let Some(ui) = self.ui() {
            ui.set_loading(true);
        }
        self.update_chrome();
        std::thread::spawn(move || {
            let _com = ComApartment::sta();
            let (kind, result) = if path.is_empty() {
                (View::Home, Ok(listing::recent_files(40)))
            } else {
                (View::Folder, listing::list_dir(&path))
            };
            post(move |app| app.on_listing(generation, kind, result, soft));
        });
    }

    pub fn reload(&mut self) {
        if self.view_kind == View::Search {
            let query = self.filter.clone();
            self.start_search(&query);
            return;
        }
        let path = self.current().to_string();
        self.load(&path, true);
    }

    fn on_listing(&mut self, generation: u64, kind: View, result: Result<Vec<Entry>, String>, soft: bool) {
        if generation != self.generation {
            return;
        }
        let Some(ui) = self.ui() else { return };
        // O que ficar selecionado depois.
        let (keep, focus) = if let Some(paths) = self.select_after.take() {
            (paths, self.focus_after.take())
        } else if soft {
            (self.selected_paths().into_iter().collect(), self.cursor.map(|c| self.entry(c).path.clone()))
        } else {
            let tab = &mut self.tabs[self.active];
            (std::mem::take(&mut tab.selected), tab.focus.take())
        };
        let scroll = soft.then(|| ui.get_scroll_y());
        self.view_kind = kind;
        match result {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
            }
            Err(e) => {
                self.entries.clear();
                self.error = Some(e);
            }
        }
        self.rebuild_view();
        self.restore_selection(&keep, focus.as_deref());
        if let Some(index) = self.index_after.take()
            && self.selected_count() == 0 && !self.view.is_empty() {
                let i = index.min(self.view.len() - 1);
                self.sel[i] = true;
                self.cursor = Some(i);
                self.anchor = Some(i);
            }
        self.rebuild_rows();
        ui.set_loading(false);
        match scroll {
            Some(y) => ui.invoke_scroll_to(y),
            None => {
                ui.invoke_scroll_to(0.0);
                if let Some(c) = self.cursor {
                    ui.invoke_reveal(c as i32);
                }
            }
        }
        if let Some(path) = self.rename_after.take()
            && let Some(i) = self.row_of(&path) {
                self.start_rename_at(i);
            }
        let watch = (self.view_kind == View::Folder).then(|| self.current().to_string());
        self.watch(watch.as_deref());
        self.update_chrome();
        self.after_selection();
        if kind == View::Home {
            self.rebuild_tiles();
        }
    }

    // ------------------------------------------------------------------ vista e linhas

    fn entry(&self, row: usize) -> &Entry {
        &self.entries[self.view[row]]
    }

    fn row_of(&self, path: &str) -> Option<usize> {
        self.view.iter().position(|&i| self.entries[i].path.eq_ignore_ascii_case(path))
    }

    fn rebuild_view(&mut self) {
        let words = if self.view_kind == View::Search { Vec::new() } else { listing::words(&self.filter) };
        let hidden = self.prefs.hidden;
        let mut view: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                (hidden || !e.hidden()) && (words.is_empty() || listing::matches(e, &words))
            })
            .collect();
        if self.view_kind != View::Home {
            listing::sort(&self.entries, &mut view, self.prefs.sort, self.prefs.desc);
        }
        self.view = view;
        self.sel = vec![false; self.view.len()];
        self.cursor = None;
        self.anchor = None;
        self.deferred_click = None;
        self.renaming = None;
        if let Some(ui) = self.ui() {
            ui.set_renaming(-1);
        }
    }

    fn restore_selection(&mut self, paths: &HashSet<String>, focus: Option<&str>) {
        if paths.is_empty() && focus.is_none() {
            return;
        }
        let lower: HashSet<String> = paths.iter().map(|p| p.to_lowercase()).collect();
        for (row, &i) in self.view.iter().enumerate() {
            if lower.contains(&self.entries[i].path.to_lowercase()) {
                self.sel[row] = true;
            }
        }
        if let Some(focus) = focus {
            self.cursor = self.row_of(focus);
            self.anchor = self.cursor;
        }
        if self.cursor.is_none() {
            self.cursor = self.sel.iter().position(|&s| s);
            self.anchor = self.cursor;
        }
    }

    fn icon_key(&self, e: &Entry) -> (String, Mode, u32) {
        let grid = self.prefs.grid;
        let list_px = 32;
        let grid_px = ((76.0 * self.scale) as u32).max(96);
        if self.view_kind == View::Private {
            // Sem arquivo no disco: só o ícone do tipo.
            let (side, px) = if grid { ("G", grid_px) } else { ("L", list_px) };
            let key = if e.is_dir { format!("{side}|dir") } else { format!("{side}|e|{}", e.ext) };
            return (key, Mode::Icon, px);
        }
        let custom_dir = e.is_dir && e.attrs & (listing::READONLY | listing::SYSTEM) != 0;
        let per_path = PER_PATH.contains(&e.ext.as_str());
        if grid {
            if THUMBS.contains(&e.ext.as_str()) {
                return (format!("G|p|{}", e.path), Mode::Thumbnail, grid_px);
            }
            if per_path || custom_dir {
                return (format!("G|p|{}", e.path), Mode::Icon, grid_px);
            }
            if e.is_dir {
                return ("G|dir".into(), Mode::Icon, grid_px);
            }
            return (format!("G|e|{}", e.ext), Mode::Icon, grid_px);
        }
        if per_path || custom_dir {
            return (format!("L|p|{}", e.path), Mode::Icon, list_px);
        }
        if e.is_dir {
            return ("L|dir".into(), Mode::Icon, list_px);
        }
        (format!("L|e|{}", e.ext), Mode::Icon, list_px)
    }

    /// De onde o Windows tira o ícone (os itens da pasta privativa não estão no disco).
    fn icon_target(&self, e: &Entry) -> String {
        if self.view_kind == View::Private { private::icon_stub(&e.ext, e.is_dir) } else { e.path.clone() }
    }

    fn make_row(&self, row: usize, key: &str, now: f64) -> FileRow {
        let e = self.entry(row);
        FileRow {
            name: e.name.as_str().into(),
            path: e.path.as_str().into(),
            kind: e.kind.as_str().into(),
            size: if e.is_dir { SharedString::new() } else { fmt::size(e.size).into() },
            date: fmt::file_time(e.modified, now).into(),
            location: e.location.as_str().into(),
            icon: self.icons.get(key),
            is_dir: e.is_dir,
            selected: self.sel[row],
            dim: e.hidden() || self.cut.contains(&e.path.to_lowercase()),
        }
    }

    fn rebuild_rows(&mut self) {
        let now = ventude_core::store::now_ts();
        self.row_keys.clear();
        self.key_rows.clear();
        let mut rows = Vec::with_capacity(self.view.len());
        let mut wanted: Vec<(String, String, Mode, u32)> = Vec::new();
        for row in 0..self.view.len() {
            let (key, mode, size) = self.icon_key(self.entry(row));
            if !key.contains("|p|") && !self.icons.images.contains_key(&key) && !self.icons.pending.contains(&key) {
                wanted.push((key.clone(), self.icon_target(self.entry(row)), mode, size));
            }
            rows.push(self.make_row(row, &key, now));
            self.key_rows.entry(key.clone()).or_default().push(row);
            self.row_keys.push(key);
        }
        // Os de baixo primeiro: a fila entrega o último pedido antes.
        for (key, target, mode, size) in wanted.into_iter().rev() {
            self.icons.want(&key, &target, size, mode);
        }
        self.files.set_vec(rows);
        self.last_range = (-1, -1);
        self.check_range();
        self.update_status();
    }

    fn refresh_row(&mut self, row: usize) {
        if row >= self.view.len() {
            return;
        }
        let now = ventude_core::store::now_ts();
        let key = self.row_keys[row].clone();
        let data = self.make_row(row, &key, now);
        self.files.set_row_data(row, data);
    }

    /// Pede ícones/miniaturas próprios só do que está na tela (e um pouco em volta).
    fn check_range(&mut self) {
        let Some(ui) = self.ui() else { return };
        let range = (ui.get_first_visible(), ui.get_last_visible());
        if range == self.last_range || self.view.is_empty() {
            return;
        }
        self.last_range = range;
        let margin = if self.prefs.grid { ui.get_cols().max(1) * 2 } else { 12 };
        let first = (range.0 - margin).max(0) as usize;
        let last = ((range.1 + margin).max(0) as usize).min(self.view.len().saturating_sub(1));
        // Do fim para o começo: o topo da tela sai primeiro da fila.
        for row in (first..=last).rev() {
            let key = &self.row_keys[row];
            if key.contains("|p|") && !self.icons.images.contains_key(key) {
                let (key, mode, size) = self.icon_key(self.entry(row));
                let target = self.entry(row).path.clone();
                self.icons.want(&key, &target, size, mode);
            }
        }
        if self.icons.per_path > MAX_PER_PATH {
            self.trim_icons(first, last);
        }
    }

    /// Solta miniaturas que estão longe da tela (pastas com milhares de fotos).
    fn trim_icons(&mut self, first: usize, last: usize) {
        let keep: HashSet<String> = (first..=last).filter_map(|r| self.row_keys.get(r).cloned()).collect();
        let drop: Vec<String> = self.icons.images.keys().filter(|k| k.contains("|p|") && !keep.contains(*k)).cloned().collect();
        for key in &drop {
            self.icons.images.remove(key);
            if let Some(rows) = self.key_rows.get(key).cloned() {
                for row in rows {
                    if let Some(mut data) = self.files.row_data(row) {
                        data.icon = Image::default();
                        self.files.set_row_data(row, data);
                    }
                }
            }
        }
        self.icons.per_path = self.icons.images.keys().filter(|k| k.contains("|p|")).count();
    }

    fn icon_ready(&mut self, req: Request, buffer: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        self.icons.pending.remove(&req.key);
        let Some(buffer) = buffer else { return };
        let image = Image::from_rgba8_premultiplied(buffer);
        if req.key.contains("|p|") {
            self.icons.per_path += 1;
        }
        self.icons.images.insert(req.key.clone(), image.clone());
        if let Some(rows) = self.key_rows.get(&req.key).cloned() {
            for row in rows {
                if let Some(mut data) = self.files.row_data(row) {
                    data.icon = image.clone();
                    self.files.set_row_data(row, data);
                }
            }
        }
        if req.key.starts_with("S|") {
            self.rebuild_side();
            self.rebuild_tabs();
        } else if req.key.starts_with("H|") {
            self.rebuild_tiles();
        } else if let Some(path) = req.key.strip_prefix("P|")
            && self.preview_path.as_deref() == Some(path)
                && let Some(ui) = self.ui() {
                    let mut preview = ui.get_preview();
                    preview.image = image;
                    ui.set_preview(preview);
                }
    }

    // ------------------------------------------------------------------ seleção

    fn selected_rows(&self) -> Vec<usize> {
        self.sel.iter().enumerate().filter_map(|(i, &s)| s.then_some(i)).collect()
    }

    fn selected_count(&self) -> usize {
        self.sel.iter().filter(|&&s| s).count()
    }

    pub fn selected_paths(&self) -> Vec<String> {
        self.selected_rows().into_iter().map(|r| self.entry(r).path.clone()).collect()
    }

    fn set_sel(&mut self, row: usize, on: bool) {
        if row < self.sel.len() && self.sel[row] != on {
            self.sel[row] = on;
            if let Some(mut data) = self.files.row_data(row) {
                data.selected = on;
                self.files.set_row_data(row, data);
            }
        }
    }

    fn clear_selection(&mut self) {
        for row in self.selected_rows() {
            self.set_sel(row, false);
        }
    }

    fn select_only(&mut self, row: Option<usize>) {
        self.clear_selection();
        if let Some(row) = row {
            self.set_sel(row, true);
        }
        self.cursor = row;
        self.anchor = row;
        self.after_selection();
    }

    fn select_range(&mut self, to: usize, additive: bool) {
        let from = self.anchor.unwrap_or(to);
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        if !additive {
            for row in self.selected_rows() {
                if row < a || row > b {
                    self.set_sel(row, false);
                }
            }
        }
        for row in a..=b {
            self.set_sel(row, true);
        }
        self.cursor = Some(to);
        self.after_selection();
    }

    fn after_selection(&mut self) {
        self.update_status();
        if self.prefs.preview {
            self.preview_due = Some(Instant::now() + Duration::from_millis(110));
        }
    }

    fn update_status(&mut self) {
        let Some(ui) = self.ui() else { return };
        let total = self.view.len();
        let count = self.selected_count();
        let noun = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
        let left = match self.view_kind {
            View::Search if self.searching => format!("{} · buscando…", noun(total, "resultado", "resultados")),
            View::Search => noun(total, "resultado", "resultados"),
            _ => noun(total, "item", "itens"),
        };
        let right = if count == 0 {
            String::new()
        } else {
            let bytes: u64 = self.selected_rows().iter().map(|&r| self.entry(r)).filter(|e| !e.is_dir).map(|e| e.size).sum();
            let label = noun(count, "selecionado", "selecionados");
            if bytes > 0 { format!("{label} · {}", fmt::size(bytes)) } else { label }
        };
        ui.set_status_left(left.into());
        ui.set_status_right(right.into());
        ui.set_has_selection(count > 0);
        ui.set_single_selection(count == 1 && self.view_kind != View::Home);
        let empty = if let Some(error) = &self.error {
            error.clone()
        } else if total > 0 {
            String::new()
        } else if self.view_kind == View::Search {
            if self.searching { String::new() } else { "Nada encontrado.".into() }
        } else if !self.filter.is_empty() {
            "Nenhum item corresponde à busca.".into()
        } else if self.view_kind == View::Home {
            "Os arquivos abertos recentemente aparecem aqui.".into()
        } else if self.view_kind == View::Private {
            if self.vault.is_some() {
                "Arraste arquivos para cá ou use Adicionar: eles ficam cifrados e só abrem com a senha.".into()
            } else {
                String::new()
            }
        } else {
            "Esta pasta está vazia.".into()
        };
        ui.set_empty_text(empty.into());
    }

    // ------------------------------------------------------------------ mouse

    pub fn item_down(&mut self, row: usize, ctrl: bool, shift: bool) {
        self.touch_private();
        if row >= self.view.len() {
            return;
        }
        if self.renaming.is_some_and(|r| r != row) {
            self.finish_rename(true);
        }
        self.deferred_click = None;
        if shift {
            self.select_range(row, ctrl);
        } else if ctrl {
            let on = !self.sel[row];
            self.set_sel(row, on);
            self.cursor = Some(row);
            self.anchor = Some(row);
            self.after_selection();
        } else if self.sel[row] {
            // Pode ser o começo de um arrasto do grupo: só desmarca os outros se for um clique.
            self.deferred_click = Some(row);
            self.cursor = Some(row);
            self.anchor = Some(row);
        } else {
            self.select_only(Some(row));
        }
    }

    pub fn item_click(&mut self, row: usize) {
        if self.deferred_click.take() == Some(row) && self.selected_count() > 1 {
            self.select_only(Some(row));
        }
    }

    pub fn item_open(&mut self, row: usize) {
        if row >= self.view.len() {
            return;
        }
        let rows = if self.sel[row] { self.selected_rows() } else { vec![row] };
        self.open_rows(&rows);
    }

    fn open_rows(&mut self, rows: &[usize]) {
        if self.in_private() {
            self.private_open_rows(rows);
            return;
        }
        let entries: Vec<Entry> = rows.iter().map(|&r| self.entry(r).clone()).collect();
        // Uma pasta: entra nela. Vários itens: abre cada arquivo (pastas em abas novas).
        if entries.len() == 1 {
            let e = &entries[0];
            if e.is_dir {
                self.navigate(&e.path);
                return;
            }
            if e.ext == "lnk"
                && let Some(target) = ventude_win::shortcut::resolve(&e.path)
                    && Path::new(&target).is_dir() {
                        self.navigate(&target);
                        return;
                    }
            self.open_external(e.path.clone());
            return;
        }
        for e in entries {
            if e.is_dir {
                self.new_tab(&e.path, false);
            } else {
                self.open_external(e.path);
            }
        }
    }

    fn open_external(&mut self, path: String) {
        let hwnd = self.hwnd;
        std::thread::spawn(move || {
            let _com = ComApartment::sta();
            if let Err(e) = launch::open(&path, hwnd) {
                post(move |app| app.show_message(&format!("Não abriu: {e}"), true));
            }
        });
    }

    pub fn item_middle(&mut self, row: usize) {
        if row < self.view.len() && self.entry(row).is_dir {
            let path = self.entry(row).path.clone();
            self.new_tab(&path, false);
        }
    }

    pub fn background_down(&mut self) {
        self.finish_rename(true);
        self.select_only(None);
    }

    pub fn item_menu(&mut self, row: usize) {
        self.deferred_click = None;
        if row >= self.view.len() {
            return;
        }
        if !self.sel[row] {
            self.select_only(Some(row));
        }
        let (x, y) = dwm::cursor_pos();
        self.menu_for_selection(x, y);
    }

    fn menu_for_selection(&mut self, x: i32, y: i32) {
        if self.in_private() {
            self.private_menu((x, y));
            return;
        }
        // Shift + botão direito: direto o menu clássico do Windows.
        if !dwm::shift_down() {
            self.selection_menu((x, y));
            return;
        }
        let items = self.selected_paths();
        if items.is_empty() {
            return;
        }
        let folder = Path::new(&items[0]).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut extras = Vec::new();
        let single_dir = items.len() == 1 && Path::new(&items[0]).is_dir();
        if single_dir {
            extras.push(Extra { id: X_NEW_TAB, label: "Abrir em nova aba".into() });
            self.folder_extras(&items[0], &mut extras);
        }
        if self.view_kind != View::Folder && items.len() == 1 {
            extras.push(Extra { id: X_LOCATION, label: "Abrir local do arquivo".into() });
        }
        extras.push(Extra { id: X_COPY_PATH, label: "Copiar como caminho".into() });
        extras.push(Extra { id: private::X_TO_PRIVATE, label: "Guardar na pasta privativa".into() });
        self.shell.context_menu(&folder, items, (x, y), extras, self.hwnd, true);
    }

    fn folder_extras(&self, folder: &str, extras: &mut Vec<Extra>) {
        extras.push(Extra { id: X_TERMINAL, label: "Abrir no Terminal".into() });
        if let Some((name, _)) = launch::find_editor() {
            extras.push(Extra { id: X_EDITOR, label: format!("Abrir no {name}") });
        }
        extras.push(Extra { id: X_AGENT, label: "Abrir o Claude Code aqui".into() });
        if self.pin_of(folder).is_some() {
            extras.push(Extra { id: X_UNPIN, label: "Desafixar da lateral".into() });
        } else {
            extras.push(Extra { id: X_PIN, label: "Fixar na lateral".into() });
        }
    }

    pub fn background_menu(&mut self) {
        let screen = dwm::cursor_pos();
        if self.in_private() {
            self.private_background_menu(screen);
            return;
        }
        if !self.real_folder() {
            return;
        }
        if !dwm::shift_down() {
            self.folder_background_menu(screen);
            return;
        }
        let folder = self.current().to_string();
        let mut extras = Vec::new();
        self.folder_extras(&folder, &mut extras);
        extras.push(Extra { id: X_COPY_PATH, label: "Copiar caminho desta pasta".into() });
        extras.push(Extra { id: X_WINDOWS, label: "Abrir no Explorador do Windows".into() });
        self.shell.context_menu(&folder, Vec::new(), screen, extras, self.hwnd, true);
    }

    pub fn item_drag(&mut self, row: usize) {
        if self.dragging || row >= self.view.len() || self.view_kind == View::Home && self.entries.is_empty() {
            return;
        }
        if self.in_private() {
            // Para tirar daqui: Restaurar ou Salvar uma cópia (decifrar para arrastar deixaria cópias soltas).
            return;
        }
        if !self.sel[row] {
            self.select_only(Some(row));
        }
        self.deferred_click = None;
        self.dragging = true;
        self.shell.drag(self.selected_paths(), self.ui_thread);
    }

    fn drag_done(&mut self) {
        self.dragging = false;
        // O mouse foi solto fora do alcance da janela (o arrasto capturou): avisa a interface para
        // ela não achar que o botão continua apertado.
        if let Some(ui) = self.ui() {
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased {
                position: slint::LogicalPosition::new(-10000.0, -10000.0),
                button: slint::platform::PointerEventButton::Left,
            });
        }
        self.dirty_at = Some(Instant::now());
    }

    // ------------------------------------------------------------------ soltar arquivos

    /// Para onde iria um arrasto no ponto de tela (pixels físicos); acende o destino.
    pub fn drop_target(&mut self, sx: i32, sy: i32) -> Option<String> {
        let ui = self.ui()?;
        let (cx, cy) = dwm::screen_to_client(self.hwnd, sx, sy);
        let hit = ui.invoke_drop_target(cx as f32 / self.scale, cy as f32 / self.scale);
        // Na pasta privativa (aberta) também se solta; trancada, a tela da senha cobre a lista.
        let here = self.real_folder() || (self.in_private() && self.vault.is_some() && !self.changing_password);
        let (highlight, dest) = if hit >= 0 {
            let row = hit as usize;
            if row < self.view.len() && self.entry(row).is_dir && (self.vault.is_some() || !self.in_private()) {
                (hit, Some(self.entry(row).path.clone()))
            } else if here {
                (-1, Some(self.current().to_string()))
            } else {
                (-2, None)
            }
        } else if hit == -1 {
            if here { (-1, Some(self.current().to_string())) } else { (-2, None) }
        } else if hit <= -100 {
            let index = (-100 - hit) as usize;
            match self.side.get(index) {
                Some(Side::Recycle) => (hit, Some(RECYCLE.to_string())),
                Some(item) => match item.path() {
                    Some(p) => (hit, Some(p.to_string())),
                    None => (-2, None),
                },
                None => (-2, None),
            }
        } else {
            (-2, None)
        };
        ui.set_drop_hover(highlight);
        dest
    }

    pub fn drop_leave(&mut self) {
        if let Some(ui) = self.ui() {
            ui.set_drop_hover(-2);
        }
    }

    pub fn dropped(&mut self, files: Vec<String>, dest: String, moving: bool) {
        if let Some(rel) = private::rel_of(&dest) {
            self.private_import(files, rel);
            return;
        }
        if dest == RECYCLE {
            self.start_op(ventude_win::fileops::Kind::Recycle, files, String::new(), ventude_win::fileops::Conflict::Replace);
        } else {
            self.transfer(files, dest, moving);
        }
    }

    // ------------------------------------------------------------------ comandos

    fn private_no_clipboard(&mut self) -> bool {
        if self.in_private() {
            self.show_message("Na pasta privativa, use “Restaurar” ou “Salvar uma cópia em…” (botão direito).", false);
        }
        self.in_private()
    }

    pub fn copy(&mut self) {
        let items = self.selected_paths();
        if items.is_empty() || self.private_no_clipboard() {
            return;
        }
        self.set_cut(HashSet::new());
        self.shell.copy(items);
        self.show_message("Copiado.", false);
    }

    pub fn cut_selection(&mut self) {
        let items = self.selected_paths();
        if items.is_empty() || self.private_no_clipboard() {
            return;
        }
        self.set_cut(items.iter().map(|p| p.to_lowercase()).collect());
        self.shell.cut(items);
    }

    fn set_cut(&mut self, cut: HashSet<String>) {
        let before = std::mem::replace(&mut self.cut, cut);
        for row in 0..self.view.len() {
            let key = self.entry(row).path.to_lowercase();
            if before.contains(&key) != self.cut.contains(&key) {
                self.refresh_row(row);
            }
        }
    }

    pub fn paste(&mut self) {
        if self.in_private() {
            // Colar na pasta privativa = guardar cifrado o que foi copiado (os originais ficam).
            let files = ventude_win::shell::clipboard_files();
            if self.vault.is_some() && !files.is_empty() {
                let rel = private::rel_of(self.current()).unwrap_or_default();
                self.private_import(files, rel);
            }
            return;
        }
        if !self.real_folder() {
            return;
        }
        let folder = self.current().to_string();
        let files = ventude_win::shell::clipboard_files();
        if files.is_empty() {
            // Sem lista de arquivos (anexos, itens de dentro de um .zip): o Windows cola do jeito dele.
            self.shell.paste(&folder, self.hwnd);
        } else {
            self.transfer(files, folder, ventude_win::shell::clipboard_is_cut());
        }
    }

    pub fn delete(&mut self, permanent: bool) {
        let rows = self.selected_rows();
        if rows.is_empty() || self.view_kind == View::Home {
            return;
        }
        self.index_after = rows.first().copied();
        let items = rows.iter().map(|&r| self.entry(r).path.clone()).collect();
        if self.in_private() {
            self.private_delete(items);
            return;
        }
        self.confirm_delete(items, permanent);
    }

    pub fn new_folder(&mut self) {
        if self.in_private() {
            self.private_new_folder();
            return;
        }
        if !self.real_folder() {
            return;
        }
        let folder = self.current().to_string();
        self.shell.new_folder(&folder, "Nova pasta", self.hwnd);
    }

    pub fn copy_path(&mut self, items: &[String]) {
        let text = items.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join("\r\n");
        if clipboard::set_text(&text) {
            self.show_message(if items.len() == 1 { "Caminho copiado." } else { "Caminhos copiados." }, false);
        }
    }

    pub fn open_terminal(&mut self) {
        if let Err(e) = launch::open_terminal(self.current()) {
            self.show_message(&e, true);
        }
    }

    // ------------------------------------------------------------------ renomear

    pub fn start_rename(&mut self) {
        if self.view_kind == View::Home {
            return;
        }
        let row = if self.selected_count() == 1 { self.selected_rows().first().copied() } else { self.cursor };
        if let Some(row) = row {
            self.start_rename_at(row);
        }
    }

    fn start_rename_at(&mut self, row: usize) {
        self.select_only(Some(row));
        self.renaming = Some(row);
        if let Some(ui) = self.ui() {
            ui.set_rename_stem(self.entry(row).stem_len() as i32);
            ui.set_renaming(row as i32);
            ui.invoke_reveal(row as i32);
        }
    }

    pub fn rename_done(&mut self, text: &str) {
        let Some(row) = self.renaming.take() else { return };
        if let Some(ui) = self.ui() {
            ui.set_renaming(-1);
        }
        if row >= self.view.len() {
            return;
        }
        let entry = self.entry(row).clone();
        let name = text.trim();
        if name.is_empty() || name == entry.name {
            return;
        }
        if let Some(bad) = name.chars().find(|c| r#"\/:*?"<>|"#.contains(*c)) {
            self.show_message(&format!("Um nome não pode ter o caractere {bad}"), true);
            return;
        }
        if self.in_private() {
            self.private_rename(&entry.path, name);
            return;
        }
        let new_path = Path::new(&entry.path).with_file_name(name).to_string_lossy().into_owned();
        self.select_after = Some(HashSet::from([new_path.clone()]));
        self.focus_after = Some(new_path);
        self.shell.rename(&entry.path, name, self.hwnd);
    }

    fn finish_rename(&mut self, _commit: bool) {
        // A caixa confirma sozinha ao perder o foco; aqui só some com ela.
        if self.renaming.take().is_some()
            && let Some(ui) = self.ui() {
                ui.set_renaming(-1);
            }
    }

    // ------------------------------------------------------------------ busca

    pub fn search_edited(&mut self, text: &str) {
        self.filter = text.to_string();
        if self.view_kind == View::Search {
            if text.trim().is_empty() {
                let path = self.current().to_string();
                self.load(&path, false);
            }
            return;
        }
        let keep: HashSet<String> = self.selected_paths().into_iter().collect();
        self.rebuild_view();
        self.restore_selection(&keep, None);
        self.rebuild_rows();
        if let Some(ui) = self.ui() {
            ui.invoke_scroll_to(0.0);
        }
    }

    pub fn search_accepted(&mut self, text: &str) {
        let query = text.trim().to_string();
        if query.is_empty() || self.current().is_empty() || self.in_private() {
            // No Início, Enter abre o primeiro resultado do filtro.
            if !self.view.is_empty() && !query.is_empty() {
                self.open_rows(&[self.cursor.unwrap_or(0)]);
            }
            return;
        }
        self.start_search(&query);
    }

    fn start_search(&mut self, query: &str) {
        self.filter = query.to_string();
        let generation = self.search_generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.generation += 1;
        self.view_kind = View::Search;
        self.searching = true;
        self.entries.clear();
        self.error = None;
        self.icons.forget_queue();
        self.rebuild_view();
        self.rebuild_rows();
        self.watch(None);
        self.update_chrome();
        let root = self.current().to_string();
        let query = query.to_string();
        let hidden = self.prefs.hidden;
        let cancel = self.search_generation.clone();
        std::thread::spawn(move || {
            let _com = ComApartment::sta();
            listing::search_tree(&root, &query, hidden, cancel, generation, |batch, done| {
                post(move |app| app.search_batch(generation, batch, done));
            });
        });
    }

    fn search_batch(&mut self, generation: u64, batch: Vec<Entry>, done: bool) {
        if generation != self.search_generation.load(Ordering::Relaxed) || self.view_kind != View::Search {
            return;
        }
        let now = ventude_core::store::now_ts();
        for entry in batch {
            self.entries.push(entry);
            let index = self.entries.len() - 1;
            self.view.push(index);
            self.sel.push(false);
            let row = self.view.len() - 1;
            let (key, mode, size) = self.icon_key(self.entry(row));
            if !key.contains("|p|") {
                let target = self.entry(row).path.clone();
                self.icons.want(&key, &target, size, mode);
            }
            let data = self.make_row(row, &key, now);
            self.files.push(data);
            self.key_rows.entry(key.clone()).or_default().push(row);
            self.row_keys.push(key);
        }
        if done {
            self.searching = false;
        }
        self.last_range = (-1, -1);
        self.check_range();
        self.update_status();
    }

    // ------------------------------------------------------------------ ordem e exibição

    pub fn set_sort(&mut self, key: i32) {
        if key < 0 {
            self.prefs.desc = !self.prefs.desc;
        } else {
            let key = SortKey::from_index(key);
            if key == self.prefs.sort {
                self.prefs.desc = !self.prefs.desc;
            } else {
                self.prefs.sort = key;
                self.prefs.desc = matches!(key, SortKey::Modified | SortKey::Size);
            }
        }
        if let Some(ui) = self.ui() {
            ui.set_sort_key(self.prefs.sort.index());
            ui.set_sort_desc(self.prefs.desc);
        }
        self.reshape();
        self.save_prefs();
    }

    /// Refaz a vista (ordem, ocultos) mantendo a seleção.
    fn reshape(&mut self) {
        let keep: HashSet<String> = self.selected_paths().into_iter().collect();
        let focus = self.cursor.map(|c| self.entry(c).path.clone());
        let kind = self.view_kind;
        self.rebuild_view();
        self.view_kind = kind;
        self.restore_selection(&keep, focus.as_deref());
        self.rebuild_rows();
        if let (Some(ui), Some(c)) = (self.ui(), self.cursor) {
            ui.invoke_reveal(c as i32);
        }
    }

    pub fn set_grid(&mut self, grid: bool) {
        if self.prefs.grid == grid {
            return;
        }
        self.prefs.grid = grid;
        if let Some(ui) = self.ui() {
            ui.set_grid(grid);
        }
        self.icons.forget_queue();
        self.rebuild_rows();
        if let (Some(ui), Some(c)) = (self.ui(), self.cursor) {
            ui.invoke_reveal(c as i32);
        }
        self.save_prefs();
    }

    pub fn toggle_hidden(&mut self) {
        self.prefs.hidden = !self.prefs.hidden;
        if let Some(ui) = self.ui() {
            ui.set_show_hidden(self.prefs.hidden);
        }
        self.reshape();
        self.save_prefs();
        self.show_message(if self.prefs.hidden { "Mostrando itens ocultos." } else { "Itens ocultos escondidos." }, false);
    }

    pub fn toggle_preview(&mut self) {
        self.prefs.preview = !self.prefs.preview;
        if let Some(ui) = self.ui() {
            ui.set_preview_visible(self.prefs.preview);
        }
        if self.prefs.preview {
            self.preview_path = None;
            self.preview_due = Some(Instant::now());
        }
        self.save_prefs();
    }

    pub fn sidebar_resized(&mut self, width: f32) {
        self.prefs.sidebar = width;
        self.save_prefs();
    }

    // ------------------------------------------------------------------ visualização

    fn load_preview(&mut self) {
        let Some(ui) = self.ui() else { return };
        let rows = self.selected_rows();
        let Some(&row) = rows.first().filter(|_| rows.len() == 1) else {
            self.preview_path = None;
            ui.set_preview(Preview { empty: true, ..Default::default() });
            return;
        };
        let e = self.entry(row).clone();
        if self.preview_path.as_deref() == Some(e.path.as_str()) {
            return;
        }
        self.preview_path = Some(e.path.clone());
        let now = ventude_core::store::now_ts();
        let mut info = Vec::new();
        if !e.is_dir {
            info.push(format!("Tamanho: {}", fmt::size(e.size)));
        }
        info.push(format!("Modificado: {}", fmt::file_time(e.modified, now)));
        if e.created > 0.0 {
            info.push(format!("Criado: {}", fmt::file_time(e.created, now)));
        }
        if !e.location.is_empty() {
            info.push(format!("Em: {}", e.location));
        }
        let key = format!("P|{}", e.path);
        if self.in_private() {
            ui.set_preview(Preview {
                name: e.name.as_str().into(),
                kind: e.kind.as_str().into(),
                info: format!("{}\nCifrado na pasta privativa", info.join("\n")).into(),
                image: Image::default(),
                text: SharedString::new(),
                empty: false,
            });
            let is_text = TEXTS.contains(&e.ext.as_str()) && e.size < 4_000_000;
            self.private_preview(&e, is_text);
            return;
        }
        ui.set_preview(Preview {
            name: e.name.as_str().into(),
            kind: e.kind.as_str().into(),
            info: info.join("\n").into(),
            image: self.icons.get(&key),
            text: SharedString::new(),
            empty: false,
        });
        let size = ((260.0 * self.scale) as u32).max(256);
        self.icons.want(&key, &e.path, size, Mode::Thumbnail);
        // Detalhes que pedem disco: texto do arquivo, tamanho da imagem, itens da pasta.
        let path = e.path.clone();
        let is_text = TEXTS.contains(&e.ext.as_str()) && e.size < 4_000_000;
        let is_image = IMAGES.contains(&e.ext.as_str());
        let is_dir = e.is_dir;
        std::thread::spawn(move || {
            let mut extra = None;
            let mut text = None;
            if is_dir
                && let Ok(read) = std::fs::read_dir(&path) {
                    let n = read.count();
                    extra = Some(if n == 1 { "1 item dentro".to_string() } else { format!("{n} itens dentro") });
                }
            if is_image
                && let Ok(size) = imagesize::size(&path) {
                    let (w, h) = (size.width, size.height);
                    extra = Some(format!("Dimensões: {w} × {h}"));
                }
            if is_text
                && let Ok(mut file) = std::fs::File::open(&path) {
                    use std::io::Read;
                    let mut buf = vec![0u8; 6000];
                    let n = file.read(&mut buf).unwrap_or(0);
                    buf.truncate(n);
                    let content = String::from_utf8_lossy(&buf).replace('\r', "").replace('\t', "    ");
                    text = Some(content.lines().take(80).collect::<Vec<_>>().join("\n"));
                }
            post(move |app| {
                if app.preview_path.as_deref() != Some(path.as_str()) {
                    return;
                }
                let Some(ui) = app.ui() else { return };
                let mut preview = ui.get_preview();
                if let Some(extra) = extra {
                    preview.info = format!("{}\n{extra}", preview.info).into();
                }
                if let Some(text) = text {
                    preview.text = text.into();
                }
                ui.set_preview(preview);
            });
        });
    }

    // ------------------------------------------------------------------ teclado

    pub fn key(&mut self, event: &slint::language::KeyEvent) -> bool {
        self.touch_private();
        let text = event.text.as_str();
        let (ctrl, shift, alt) = (event.modifiers.control, event.modifiers.shift, event.modifiers.alt);
        let lower = text.to_lowercase();
        let ch = text.chars().next().unwrap_or('\0');
        if self.dialog_open() {
            return self.dialog_key(ch);
        }
        if self.menu_open() {
            return self.menu_key(ch);
        }
        let count = self.view.len();
        let cols = if self.prefs.grid { self.ui().map(|u| u.get_cols().max(1) as usize).unwrap_or(1) } else { 1 };
        let page = self.ui().map(|u| (u.get_last_visible() - u.get_first_visible() - 1).max(1) as usize).unwrap_or(10);
        let page = if self.prefs.grid { page.max(cols) } else { page };
        match ch {
            '\u{F700}' if alt => self.up(),
            '\u{F702}' if alt => self.back(),
            '\u{F703}' if alt => self.forward(),
            '\u{F700}' => self.move_cursor(-(cols as isize), shift),
            '\u{F701}' => self.move_cursor(cols as isize, shift),
            '\u{F702}' if self.prefs.grid => self.move_cursor(-1, shift),
            '\u{F703}' if self.prefs.grid => self.move_cursor(1, shift),
            '\u{F72C}' => self.move_cursor(-(page as isize), shift),
            '\u{F72D}' => self.move_cursor(page as isize, shift),
            '\u{F729}' if count > 0 => self.move_to(0, shift),
            '\u{F72B}' if count > 0 => self.move_to(count - 1, shift),
            '\n' if alt => {
                if let Some(path) = self.selected_paths().first().cloned().or_else(|| self.real_folder().then(|| self.current().to_string())) {
                    let _ = launch::properties(&path, self.hwnd);
                }
            }
            '\n' => {
                let rows = self.selected_rows();
                if !rows.is_empty() {
                    self.open_rows(&rows);
                }
            }
            '\u{8}' => self.back(),
            '\u{F705}' => self.start_rename(),
            '\u{F708}' => self.reload(),
            '\u{F706}' => self.focus_search(),
            '\u{F707}' => self.edit_path(),
            '\u{7f}' => self.delete(shift),
            '\u{1b}' => {
                if self.renaming.is_some() {
                    self.finish_rename(false);
                } else if !self.filter.is_empty() || self.view_kind == View::Search {
                    if let Some(ui) = self.ui() {
                        ui.set_search_text(SharedString::new());
                    }
                    self.search_edited("");
                } else {
                    self.select_only(None);
                }
            }
            '\u{F735}' => self.menu_from_keyboard(),
            '\u{F709}' if shift => self.menu_from_keyboard(),
            '\t' if ctrl => {
                let n = self.tabs.len();
                let next = if shift { (self.active + n - 1) % n } else { (self.active + 1) % n };
                self.select_tab(next);
            }
            _ if ctrl && shift => match lower.as_str() {
                "n" => self.new_folder(),
                "c" => {
                    let items = self.selected_paths();
                    let items = if items.is_empty() && self.real_folder() { vec![self.current().to_string()] } else { items };
                    self.copy_path(&items);
                }
                "1" | "!" | "2" | "@" | "3" | "#" | "4" | "$" => self.set_grid(true),
                "5" | "%" | "6" | "¨" | "^" => self.set_grid(false),
                _ => return false,
            },
            _ if ctrl => match lower.as_str() {
                "a" => {
                    for row in 0..count {
                        self.set_sel(row, true);
                    }
                    self.after_selection();
                }
                "c" => self.copy(),
                "x" => self.cut_selection(),
                "v" => self.paste(),
                "t" => self.new_tab("", true),
                "w" => self.close_tab(self.active),
                "l" => self.edit_path(),
                "f" | "e" => self.focus_search(),
                "h" => self.toggle_hidden(),
                "r" => self.reload(),
                "n" => self.spawn_window(),
                _ => return false,
            },
            _ if alt => match lower.as_str() {
                "d" => self.edit_path(),
                "p" => self.toggle_preview(),
                _ => return false,
            },
            c if !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(&c) && !text.is_empty() => self.type_ahead(text),
            _ => return false,
        }
        true
    }

    fn move_cursor(&mut self, delta: isize, shift: bool) {
        let count = self.view.len();
        if count == 0 {
            return;
        }
        let target = match self.cursor {
            None => 0,
            Some(c) => (c as isize + delta).clamp(0, count as isize - 1) as usize,
        };
        self.move_to(target, shift);
    }

    fn move_to(&mut self, row: usize, shift: bool) {
        if shift {
            if self.anchor.is_none() {
                self.anchor = self.cursor.or(Some(row));
            }
            self.select_range(row, false);
        } else {
            self.select_only(Some(row));
        }
        if let Some(ui) = self.ui() {
            ui.invoke_reveal(row as i32);
        }
    }

    fn type_ahead(&mut self, text: &str) {
        let now = Instant::now();
        if now.duration_since(self.type_ahead.1) > Duration::from_millis(900) {
            self.type_ahead.0.clear();
        }
        self.type_ahead.0.push_str(&listing::fold(text));
        self.type_ahead.1 = now;
        let prefix = self.type_ahead.0.clone();
        let count = self.view.len();
        if count == 0 {
            return;
        }
        // Repetir a mesma letra passa para o próximo item com ela.
        let repeat = prefix.chars().count() > 1 && prefix.chars().all(|c| prefix.starts_with(c));
        let (needle, start) = if repeat || prefix.chars().count() == 1 {
            (prefix.chars().next().map(String::from).unwrap_or_default(), self.cursor.map(|c| c + 1).unwrap_or(0))
        } else {
            (prefix.clone(), self.cursor.unwrap_or(0))
        };
        let found = (0..count).map(|i| (start + i) % count).find(|&r| self.entry(r).folded.starts_with(&needle));
        if let Some(row) = found {
            self.move_to(row, false);
        }
    }

    fn menu_from_keyboard(&mut self) {
        let Some(ui) = self.ui() else { return };
        let size = ui.window().size();
        let (x, y) = dwm::client_to_screen(self.hwnd, size.width as i32 / 3, size.height as i32 / 3);
        if self.selected_count() > 0 {
            self.menu_for_selection(x, y);
        } else if self.in_private() {
            self.private_background_menu((x, y));
        } else if self.real_folder() {
            self.folder_background_menu((x, y));
        }
    }

    fn focus_search(&mut self) {
        if let Some(ui) = self.ui() {
            ui.invoke_focus_search();
        }
    }

    fn edit_path(&mut self) {
        if let Some(ui) = self.ui() {
            ui.set_editing_path(true);
        }
    }

    pub fn path_accepted(&mut self, text: &str) {
        let raw = text.trim().trim_matches('"');
        if raw.is_empty() || raw.eq_ignore_ascii_case("início") || raw.eq_ignore_ascii_case("inicio") {
            self.navigate("");
            return;
        }
        if private::rel_of(raw).is_some() || raw.eq_ignore_ascii_case("privado") || raw.eq_ignore_ascii_case(private::LABEL) {
            let target = if private::rel_of(raw).is_some() { raw.to_string() } else { PRIVATE.to_string() };
            self.navigate(&target);
            return;
        }
        if raw.starts_with("http://") || raw.starts_with("https://") || raw.to_lowercase().starts_with("shell:") {
            self.open_external(raw.to_string());
            return;
        }
        let expanded = expand_vars(raw);
        let mut path = PathBuf::from(&expanded);
        if expanded == "~" || expanded.starts_with("~\\") || expanded.starts_with("~/") {
            let home = ventude_core::paths::user_home();
            path = home.join(expanded.trim_start_matches('~').trim_start_matches(['\\', '/']));
        } else if path.is_relative() && !self.current().is_empty() {
            path = Path::new(self.current()).join(path);
        }
        let full = path.to_string_lossy().into_owned();
        if path.is_dir() || path.is_file() {
            if path.is_file() {
                self.open_external(full);
            } else {
                self.navigate(&full);
            }
        } else {
            self.show_message(&format!("O Windows não encontra “{raw}”."), true);
        }
    }

    // ------------------------------------------------------------------ abas

    fn save_tab_state(&mut self) {
        let selected: HashSet<String> = self.selected_paths().into_iter().collect();
        let focus = self.cursor.map(|c| self.entry(c).path.clone());
        let tab = &mut self.tabs[self.active];
        tab.selected = selected;
        tab.focus = focus;
    }

    pub fn new_tab(&mut self, path: &str, activate: bool) {
        self.tabs.insert(self.active + 1, Tab::new(path));
        if activate {
            self.select_tab(self.active + 1);
        } else {
            self.rebuild_tabs();
            self.save_prefs();
        }
    }

    /// Pedido de fora (ilha, busca, Doca): a aba que já mostra a pasta; senão o Início aberto vai
    /// para ela; senão uma aba nova. Sem pasta, a janela só vem para a frente.
    pub fn open_request(&mut self, path: Option<String>, select: Option<String>) {
        let Some(target) = select.or(path).map(|p| Self::normalize(&p)).filter(|p| !p.is_empty()) else { return };
        self.menu_close();
        let file = Path::new(&target).is_file();
        let folder = if file { Path::new(&target).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default() } else { target.clone() };
        if let Some(i) = self.tabs.iter().position(|t| t.path.eq_ignore_ascii_case(&folder)) {
            self.select_tab(i);
        } else if Path::new(&folder).is_dir() && !self.current().is_empty() {
            self.new_tab(&folder, true);
        }
        if file || !self.current().eq_ignore_ascii_case(&folder) {
            self.navigate(&target);
        }
    }

    pub fn select_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active {
            return;
        }
        self.save_tab_state();
        self.finish_rename(false);
        self.active = index;
        self.filter.clear();
        if let Some(ui) = self.ui() {
            ui.set_search_text(SharedString::new());
        }
        self.rebuild_tabs();
        let path = self.current().to_string();
        self.load(&path, false);
        self.save_prefs();
    }

    pub fn close_tab(&mut self, index: usize) {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return;
        }
        let was_active = index == self.active;
        self.tabs.remove(index);
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        self.rebuild_tabs();
        if was_active {
            let path = self.current().to_string();
            self.load(&path, false);
        }
        self.save_prefs();
    }

    fn spawn_window(&mut self) {
        if let Ok(exe) = std::env::current_exe() {
            let mut cmd = std::process::Command::new(exe);
            if !self.current().is_empty() {
                cmd.arg(self.current());
            }
            let _ = cmd.arg("--nova-janela").spawn();
        }
    }

    fn tab_title(&mut self, path: &str) -> String {
        if path.is_empty() { "Início".into() } else { self.display_name(path) }
    }

    fn rebuild_tabs(&mut self) {
        let paths: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        let rows: Vec<TabData> = paths
            .iter()
            .map(|p| {
                let key = format!("S|{p}");
                if !p.is_empty() && private::rel_of(p).is_none() {
                    self.icons.want(&key, p, 32, Mode::Icon);
                }
                TabData { title: self.tab_title(p).into(), icon: self.icons.get(&key) }
            })
            .collect();
        self.tab_model.set_vec(rows);
        if let Some(ui) = self.ui() {
            ui.set_active_tab(self.active as i32);
        }
    }

    // ------------------------------------------------------------------ lateral e início

    fn refresh_pins(&mut self) {
        self.pins = self.store.as_ref().and_then(|s| s.pins("explorer").ok()).unwrap_or_default();
    }

    fn refresh_drives(&mut self) {
        std::thread::spawn(|| {
            let _com = ComApartment::sta();
            let drives = ventude_win::folders::drives();
            post(move |app| {
                app.drives = drives;
                app.rebuild_side();
                if app.view_kind == View::Home {
                    app.rebuild_tiles();
                }
            });
        });
    }

    fn pin_of(&self, path: &str) -> Option<&Pin> {
        self.pins.iter().find(|p| p.target.eq_ignore_ascii_case(path))
    }

    fn side_icon(&mut self, path: &str) -> Image {
        let key = format!("S|{path}");
        self.icons.want(&key, path, 32, Mode::Icon);
        self.icons.get(&key)
    }

    fn rebuild_side(&mut self) {
        let current = self.current().to_lowercase();
        let mut side = Vec::new();
        let mut rows = Vec::new();
        let header = |label: &str| SideItem { kind: 1, label: label.into(), ..Default::default() };
        side.push(Side::Home);
        rows.push(SideItem { kind: 0, label: "Início".into(), active: current.is_empty(), ..Default::default() });
        if !self.pins.is_empty() {
            side.push(Side::Header);
            rows.push(header("FIXADOS"));
            for pin in self.pins.clone() {
                let icon = self.side_icon(&pin.target);
                rows.push(SideItem {
                    kind: 0,
                    label: pin.label.as_str().into(),
                    path: pin.target.as_str().into(),
                    icon,
                    active: pin.target.to_lowercase() == current,
                    ..Default::default()
                });
                side.push(Side::Pin(pin.target.clone()));
            }
        }
        side.push(Side::Header);
        rows.push(header("PASTAS"));
        for known in self.known.clone() {
            let path = known.path.to_string_lossy().into_owned();
            let icon = self.side_icon(&path);
            rows.push(SideItem {
                kind: 0,
                label: known.label.as_str().into(),
                path: path.as_str().into(),
                icon,
                active: path.to_lowercase() == current,
                ..Default::default()
            });
            side.push(Side::Folder(path));
        }
        if !self.drives.is_empty() {
            side.push(Side::Header);
            rows.push(header("ESTE COMPUTADOR"));
            for drive in self.drives.clone() {
                let icon = self.side_icon(&drive.root);
                rows.push(SideItem {
                    kind: 2,
                    label: drive.label.as_str().into(),
                    path: drive.root.as_str().into(),
                    icon,
                    detail: if drive.total > 0 { fmt::size(drive.free).into() } else { SharedString::new() },
                    used: drive.used_fraction(),
                    active: drive.root.to_lowercase() == current || format!("{current}\\") == drive.root.to_lowercase(),
                });
                side.push(Side::Drive(drive.root.clone()));
            }
        }
        side.push(Side::Private);
        rows.push(SideItem {
            kind: 3,
            label: private::LABEL.into(),
            path: PRIVATE.into(),
            active: private::rel_of(&current).is_some(),
            ..Default::default()
        });
        side.push(Side::Recycle);
        let icon = self.side_icon(RECYCLE);
        rows.push(SideItem { kind: 0, label: "Lixeira".into(), path: RECYCLE.into(), icon, ..Default::default() });
        self.side = side;
        self.side_model.set_vec(rows);
    }

    fn rebuild_tiles(&mut self) {
        let mut tiles = Vec::new();
        let mut rows = Vec::new();
        let mut add = |app: &mut App, label: String, path: String, detail: String, used: f32, drive: bool| {
            let key = format!("H|{path}");
            app.icons.want(&key, &path, 48, Mode::Icon);
            rows.push(Tile { label: label.into(), path: path.as_str().into(), icon: app.icons.get(&key), detail: detail.into(), used, drive });
            tiles.push(path);
        };
        for known in self.known.clone().into_iter().filter(|k| k.key != "home") {
            add(self, known.label.clone(), known.path.to_string_lossy().into_owned(), String::new(), 0.0, false);
        }
        for pin in self.pins.clone() {
            add(self, pin.label.clone(), pin.target.clone(), "Fixado".into(), 0.0, false);
        }
        for drive in self.drives.clone() {
            let detail = if drive.total > 0 { format!("{} livres de {}", fmt::size(drive.free), fmt::size(drive.total)) } else { String::new() };
            add(self, drive.label.clone(), drive.root.clone(), detail, drive.used_fraction(), true);
        }
        self.tiles = tiles;
        self.tile_model.set_vec(rows);
    }

    pub fn side_open(&mut self, index: usize) {
        match self.side.get(index).cloned() {
            Some(Side::Home) => self.navigate(""),
            Some(Side::Recycle) => self.open_external("shell:RecycleBinFolder".into()),
            Some(item) => {
                if let Some(path) = item.path() {
                    self.navigate(path);
                }
            }
            None => {}
        }
    }

    pub fn side_middle(&mut self, index: usize) {
        if let Some(path) = self.side.get(index).and_then(|s| s.path().map(str::to_string)) {
            self.new_tab(&path, false);
        }
    }

    pub fn side_menu(&mut self, index: usize) {
        let (x, y) = dwm::cursor_pos();
        if !dwm::shift_down()
            && let Some(side) = self.side.get(index).cloned()
        {
            self.side_item_menu(side, (x, y));
            return;
        }
        match self.side.get(index).cloned() {
            Some(Side::Recycle) => {
                self.shell.context_menu("", vec![RECYCLE.to_string()], (x, y), Vec::new(), self.hwnd, false);
            }
            Some(Side::Private) => self.private_side_menu((x, y)),
            Some(item) => {
                let Some(path) = item.path().map(str::to_string) else { return };
                let mut extras = vec![Extra { id: X_NEW_TAB, label: "Abrir em nova aba".into() }];
                self.folder_extras(&path, &mut extras);
                let parent = Path::new(&path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                self.shell.context_menu(&parent, vec![path], (x, y), extras, self.hwnd, dwm::shift_down());
            }
            None => {}
        }
    }

    pub fn tile_open(&mut self, index: usize) {
        if let Some(path) = self.tiles.get(index).cloned() {
            self.navigate(&path);
        }
    }

    pub fn tile_middle(&mut self, index: usize) {
        if let Some(path) = self.tiles.get(index).cloned() {
            self.new_tab(&path, false);
        }
    }

    pub fn tile_menu(&mut self, index: usize) {
        if let Some(path) = self.tiles.get(index).cloned() {
            let (x, y) = dwm::cursor_pos();
            if !dwm::shift_down() {
                self.place_menu(&path, (x, y));
                return;
            }
            let mut extras = vec![Extra { id: X_NEW_TAB, label: "Abrir em nova aba".into() }];
            self.folder_extras(&path, &mut extras);
            let parent = Path::new(&path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            self.shell.context_menu(&parent, vec![path], (x, y), extras, self.hwnd, dwm::shift_down());
        }
    }

    pub fn crumb(&mut self, index: usize) {
        if let Some(path) = self.crumbs.get(index).cloned() {
            if self.view_kind == View::Search && path.eq_ignore_ascii_case(self.current()) {
                if let Some(ui) = self.ui() {
                    ui.set_search_text(SharedString::new());
                }
                self.search_edited("");
                return;
            }
            self.navigate(&path);
        }
    }

    /// Endereço, título, botões de navegação e item ativo da lateral.
    fn update_chrome(&mut self) {
        let Some(ui) = self.ui() else { return };
        let path = self.current().to_string();
        let mut crumbs: Vec<(String, String)> = Vec::new();
        if path.is_empty() {
            crumbs.push(("Início".into(), String::new()));
        } else {
            let mut acc = PathBuf::new();
            for comp in Path::new(&path).components() {
                acc.push(comp.as_os_str());
                if matches!(comp, std::path::Component::Prefix(_)) {
                    continue;
                }
                let full = acc.to_string_lossy().into_owned();
                let label = self.display_name(&full);
                crumbs.push((label, full));
            }
            if crumbs.len() > 5 {
                let cut = crumbs.len() - 4;
                let hidden = crumbs[cut - 1].1.clone();
                crumbs.drain(..cut);
                crumbs.insert(0, ("…".into(), hidden));
            }
        }
        if self.view_kind == View::Search {
            crumbs.push((format!("Busca por “{}”", self.filter), path.clone()));
        }
        let title = crumbs.last().map(|c| c.0.clone()).unwrap_or_default();
        ui.set_window_title(format!("{title} — Explorador").into());
        ui.set_crumbs(ModelRc::new(VecModel::from(
            crumbs.iter().map(|(label, path)| Crumb { label: label.as_str().into(), path: path.as_str().into() }).collect::<Vec<_>>(),
        )));
        self.crumbs = crumbs.into_iter().map(|c| c.1).collect();
        ui.set_path_text(path.as_str().into());
        let tab = &self.tabs[self.active];
        ui.set_can_back(!tab.back.is_empty());
        ui.set_can_forward(!tab.forward.is_empty());
        ui.set_can_up(!path.is_empty());
        ui.set_home(self.view_kind == View::Home && path.is_empty());
        ui.set_searching(self.view_kind == View::Search);
        ui.set_real_folder(self.real_folder());
        let hint = if path.is_empty() {
            "Filtrar recentes".to_string()
        } else if self.in_private() {
            "Filtrar a pasta privativa".to_string()
        } else {
            format!("Pesquisar em {title}")
        };
        ui.set_search_hint(hint.into());
        self.sync_lock();
        self.rebuild_side();
        self.rebuild_tabs();
    }

    // ------------------------------------------------------------------ eventos

    fn on_shell(&mut self, event: ShellEvent) {
        match event {
            ShellEvent::Extra(id, items) => {
                if !self.private_extra(id, items.clone()) {
                    self.on_extra(id, items);
                }
            }
            ShellEvent::Picked(tag, paths, items) => self.private_picked(tag, paths, items),
            ShellEvent::Rename(path) => {
                if let Some(row) = self.row_of(&path) {
                    self.start_rename_at(row);
                }
            }
            ShellEvent::Changed(path) => {
                if path.eq_ignore_ascii_case(self.current()) || self.view_kind != View::Folder {
                    self.dirty_at = Some(Instant::now() - Duration::from_millis(200));
                }
            }
            ShellEvent::Created(full) => {
                self.rename_after = Some(full.clone());
                self.select_after = Some(HashSet::from([full.clone()]));
                self.focus_after = Some(full);
                self.reload();
            }
            ShellEvent::Failed(message) => self.show_message(&message, true),
            ShellEvent::DragDone(_) => self.drag_done(),
        }
    }

    fn on_extra(&mut self, id: u32, items: Vec<String>) {
        let target = items.first().cloned().unwrap_or_else(|| self.current().to_string());
        match id {
            X_NEW_TAB => {
                for path in items.iter().filter(|p| Path::new(p).is_dir()) {
                    self.new_tab(path, false);
                }
            }
            X_TERMINAL => {
                if let Err(e) = launch::open_terminal(&target) {
                    self.show_message(&e, true);
                }
            }
            X_EDITOR => match launch::open_in_editor(&target) {
                Ok(name) => self.show_message(&format!("Abrindo no {name}…"), false),
                Err(e) => self.show_message(&e, true),
            },
            X_AGENT => {
                if let Err(e) = launch::open_agent(&target, "claude") {
                    self.show_message(&e, true);
                }
            }
            X_COPY_PATH => {
                let items = if items.is_empty() { vec![target] } else { items };
                self.copy_path(&items);
            }
            X_PIN => {
                let label = self.display_name(&target);
                if let Some(store) = &self.store {
                    let _ = store.add_pin("explorer", "folder", &label, &target, false);
                }
                self.refresh_pins();
                self.rebuild_side();
                self.show_message(&format!("{label} fixado na lateral."), false);
            }
            X_UNPIN => {
                if let (Some(store), Some(pin)) = (&self.store, self.pin_of(&target)) {
                    let _ = store.remove_pin(pin.id);
                }
                self.refresh_pins();
                self.rebuild_side();
            }
            X_WINDOWS => {
                let folder = self.current().to_string();
                self.open_external(folder);
            }
            X_LOCATION => {
                let folder = Path::new(&target).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                self.select_after = Some(HashSet::from([target.clone()]));
                self.focus_after = Some(target);
                self.go(&folder, true);
            }
            _ => {}
        }
    }

    fn watch(&mut self, path: Option<&str>) {
        if self.watched.as_deref() == path {
            return;
        }
        if let (Some(w), Some(old)) = (self.watcher.as_mut(), self.watched.take()) {
            let _ = w.unwatch(Path::new(&old));
        }
        let Some(path) = path else { return };
        if self.watcher.is_none() {
            static QUEUED: AtomicBool = AtomicBool::new(false);
            self.watcher = notify::recommended_watcher(|res: notify::Result<notify::Event>| {
                if res.is_ok() && !QUEUED.swap(true, Ordering::AcqRel) {
                    post(|app| {
                        QUEUED.store(false, Ordering::Release);
                        app.dirty_at = Some(Instant::now());
                    });
                }
            })
            .ok();
        }
        if let Some(w) = self.watcher.as_mut()
            && w.watch(Path::new(path), notify::RecursiveMode::NonRecursive).is_ok() {
                self.watched = Some(path.to_string());
            }
    }

    pub fn show_message(&mut self, text: &str, error: bool) {
        if let Some(ui) = self.ui() {
            ui.set_message(text.into());
            ui.set_message_error(error);
        }
        self.message_until = Some(Instant::now() + Duration::from_secs(if error { 7 } else { 3 }));
    }

    /// A cada ~150 ms: recarregar depois de mudanças, ícones do que apareceu, visualização.
    pub fn tick(&mut self) {
        self.ticks += 1;
        self.private_tick();
        self.overlay_tick();
        let now = Instant::now();
        if self.message_until.is_some_and(|t| now >= t) {
            self.message_until = None;
            if let Some(ui) = self.ui() {
                ui.set_message(SharedString::new());
            }
        }
        if let Some(at) = self.dirty_at
            && now.duration_since(at) >= Duration::from_millis(250) && self.renaming.is_none() && !self.dragging {
                self.dirty_at = None;
                if self.view_kind != View::Search {
                    self.reload();
                }
            }
        self.check_range();
        if self.preview_due.is_some_and(|t| now >= t) {
            self.preview_due = None;
            if self.prefs.preview {
                self.load_preview();
            }
        }
        if self.ticks.is_multiple_of(6)
            && let Some(ui) = self.ui() {
                ui.set_can_paste(ventude_win::shell::clipboard_has_files());
            }
        if self.ticks.is_multiple_of(200) {
            self.refresh_drives();
        }
    }
}

/// "%USERPROFILE%\Downloads" -> "C:\Users\...\Downloads".
fn expand_vars(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_vars() {
        assert_eq!(App::normalize("c:"), "c:\\");
        assert_eq!(App::normalize(r"C:\Users\"), r"C:\Users");
        assert_eq!(App::normalize("C:/x/y/"), r"C:\x\y");
        assert_eq!(App::normalize(r"C:\"), r"C:\");
        assert_eq!(App::normalize("  \"D:\\a\"  "), r"D:\a");
        unsafe { std::env::set_var("VENTUDE_TESTE", r"C:\t") };
        assert_eq!(expand_vars(r"%VENTUDE_TESTE%\x"), r"C:\t\x");
        assert_eq!(expand_vars("100% certo"), "100% certo");
        assert_eq!(expand_vars("%NAO_EXISTE_XYZ%"), "%NAO_EXISTE_XYZ%");
    }
}
