//! Lançador (Menu Iniciar do Ventude): a janela, os resultados agrupados, os ícones reais, os
//! fixados, "Continuar" (recentes), "Todos os apps" e Energia. Porta de `ui/shell/launcher.py` e
//! `results.py`. As ações dos resultados quem executa é a ilha (`App::run_action`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, Timer, VecModel};
use ventude_core::search::Entry;
use ventude_core::store::Pin;
use ventude_core::apps;
use ventude_win::icons::{IconWorker, Mode, Request, Rgba};

use super::{App, MenuCtx, activate, on_ui, test_dir, with_app};
use crate::command::{self, Action, Command, Context, OpenWindow};
use crate::finder::Finder;
use crate::{LaunchItem, Launcher, MenuItem, PowerButton, RecentItem, Tile};

pub const LAUNCHER_SIZE: (f32, f32) = (704.0, 584.0);
const RESULT_LIMIT: usize = 16;
const CONFIRM_FOR: Duration = Duration::from_secs(4);
const START_SEED: &str = "shell_start_seeded";
const TIPS_KEY: &str = "launcher_tips_dismissed";
const ICON_SIZE: u32 = 48;

struct RecentEntry {
    label: String,
    kind: String,
    target: String,
    ts: f64,
}

/// Linhas mostradas: o índice de cada linha no que a gerou (None = cabeçalho) e a chave do ícone.
#[derive(Default)]
struct Rows {
    source: Vec<Option<usize>>,
    icon: Vec<String>,
}

pub struct LauncherState {
    ui: Option<Launcher>,
    pub finder: Finder,
    icons: IconWorker,
    images: HashMap<String, Image>,
    pending: HashSet<String>,
    seq: u64,
    query: String,
    entries: Vec<Entry>,
    entries_seq: u64,
    results: Vec<Command>,
    results_model: Rc<VecModel<LaunchItem>>,
    result_rows: Rows,
    pins: Vec<Pin>,
    pins_model: Rc<VecModel<Tile>>,
    pin_icons: Vec<String>,
    recent: Vec<RecentEntry>,
    recent_model: Rc<VecModel<RecentItem>>,
    recent_icons: Vec<String>,
    apps: Vec<Entry>,
    apps_model: Rc<VecModel<LaunchItem>>,
    app_rows: Rows,
    category: String,
    page: String,
    armed: Option<(usize, Instant)>,
    power_armed: Option<(&'static str, Instant)>,
    windows: Vec<OpenWindow>,
    status_until: Option<Instant>,
}

/// Chave e alvo do ícone real (None: usa o ícone de traço).
fn icon_source(kind: &str, path: &str) -> Option<(String, String)> {
    if path.is_empty() || matches!(kind, "url" | "system" | "web" | "calc" | "power" | "ventude") {
        return None;
    }
    let lower = path.to_lowercase();
    if kind == "file" {
        let ext = std::path::Path::new(&lower).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        if !matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "appref-ms" | "msc") {
            return Some((format!("ext|{ext}"), path.to_string()));
        }
    }
    Some((format!("p|{lower}"), path.to_string()))
}

fn rgba_image(rgba: &Rgba) -> Image {
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba.pixels, rgba.width, rgba.height);
    Image::from_rgba8_premultiplied(buffer)
}

fn ctrl_icon(c: &Command) -> &'static str {
    match &c.ctrl {
        Some(Action::Terminal(_)) => "terminal",
        Some(Action::Reveal(_)) => "folder-open",
        Some(_) => "external",
        None => "",
    }
}

fn shift_icon(c: &Command) -> &'static str {
    match &c.shift {
        Some(Action::Editor(_)) => "code",
        Some(_) => "external",
        None => "",
    }
}

/// Grupos como no Python: a melhor correspondência no topo, depois as seções na ordem fixa.
fn group(commands: &[Command]) -> Vec<(Option<usize>, String)> {
    let Some(_) = commands.first() else { return Vec::new() };
    let mut rows = vec![(None, "melhor correspondência".to_string()), (Some(0), String::new())];
    let mut order: Vec<&str> = command::SECTION_ORDER.to_vec();
    for c in &commands[1..] {
        if !order.contains(&c.section) {
            order.push(c.section);
        }
    }
    for section in order {
        let members: Vec<usize> = (1..commands.len()).filter(|i| commands[*i].section == section).collect();
        if members.is_empty() {
            continue;
        }
        rows.push((None, section.to_lowercase()));
        rows.extend(members.into_iter().map(|i| (Some(i), String::new())));
    }
    rows
}

impl LauncherState {
    pub fn new() -> Self {
        let finder = Finder::spawn(test_dir().is_none(), |seq, entries| on_ui(move |app| app.launcher_entries(seq, entries)));
        let icons = IconWorker::spawn(|req, image| on_ui(move |app| app.launcher_icon(req, image)));
        Self {
            ui: None,
            finder,
            icons,
            images: HashMap::new(),
            pending: HashSet::new(),
            seq: 0,
            query: String::new(),
            entries: Vec::new(),
            entries_seq: 0,
            results: Vec::new(),
            results_model: Rc::new(VecModel::default()),
            result_rows: Rows::default(),
            pins: Vec::new(),
            pins_model: Rc::new(VecModel::default()),
            pin_icons: Vec::new(),
            recent: Vec::new(),
            recent_model: Rc::new(VecModel::default()),
            recent_icons: Vec::new(),
            apps: Vec::new(),
            apps_model: Rc::new(VecModel::default()),
            app_rows: Rows::default(),
            category: "Todos".into(),
            page: "home".into(),
            armed: None,
            power_armed: None,
            windows: Vec::new(),
            status_until: None,
        }
    }

    pub fn visible(&self) -> bool {
        self.ui.as_ref().is_some_and(|u| u.window().is_visible())
    }

    pub fn window(&self) -> Option<&slint::Window> {
        self.ui.as_ref().map(|u| u.window())
    }

    pub fn ui(&self) -> Option<&Launcher> {
        self.ui.as_ref()
    }

    /// Página aberta: home, results, apps, power, background, notifications.
    pub fn page(&self) -> &str {
        &self.page
    }

    /// Miniatura de uma imagem (do cache ou pedida agora).
    pub fn thumbnail(&mut self, path: &str) -> (String, Option<Image>) {
        let key = format!("t|{}", path.to_lowercase());
        if let Some(img) = self.images.get(&key) {
            return (key, Some(img.clone()));
        }
        if self.pending.insert(key.clone()) {
            self.icons.request(Request { key: key.clone(), target: path.to_string(), size: 96, mode: Mode::Thumbnail });
        }
        (key, None)
    }

    /// Ícone (do cache ou pedido agora).
    pub fn image(&mut self, kind: &str, path: &str) -> (String, Option<Image>) {
        let Some((key, target)) = icon_source(kind, path) else { return (String::new(), None) };
        if let Some(img) = self.images.get(&key) {
            return (key, Some(img.clone()));
        }
        if self.pending.insert(key.clone()) {
            self.icons.request(Request { key: key.clone(), target, size: ICON_SIZE, mode: Mode::Icon });
        }
        (key, None)
    }
}

impl App {
    fn launcher_ui(&mut self) -> Option<Launcher> {
        if self.launcher.ui.is_none() {
            let ui = match Launcher::new() {
                Ok(ui) => ui,
                Err(e) => {
                    log::warn!("Lançador: {e}");
                    return None;
                }
            };
            ui.set_results(self.launcher.results_model.clone().into());
            ui.set_pins(self.launcher.pins_model.clone().into());
            ui.set_recent(self.launcher.recent_model.clone().into());
            ui.set_apps(self.launcher.apps_model.clone().into());
            ui.on_edited(|text| with_app(move |app| app.launcher_typed(&text)));
            ui.on_activate(|key, variant| with_app(move |app| app.launcher_activate(&key, &variant)));
            ui.on_context(|kind, key, _x, _y| with_app(move |app| app.launcher_context(&kind, &key)));
            ui.on_open_page(|page| with_app(move |app| app.launcher_page(&page)));
            ui.on_pick_category(|c| with_app(move |app| app.launcher_category(&c)));
            ui.on_power_action(|key| with_app(move |app| app.launcher_power(&key)));
            ui.on_dismiss_tips(|| {
                with_app(move |app| {
                    if let Some(store) = app.store.as_ref() {
                        let _ = store.set_meta(TIPS_KEY, "1");
                    }
                    if let Some(ui) = app.launcher.ui.as_ref() {
                        ui.set_show_tips(false);
                    }
                })
            });
            ui.on_open_settings(|| {
                with_app(move |app| {
                    app.dismiss_launcher();
                    app.open_settings();
                })
            });
            ui.on_dismiss(|| with_app(App::dismiss_launcher));
            ui.on_notice(|key, action| with_app(move |app| app.notice_action(&key, &action)));
            ui.on_toggle_quiet(|| with_app(App::toggle_quiet));
            ui.on_background_open(|key| with_app(move |app| app.background_open(&key)));
            ui.on_tool(|tool| {
                with_app(move |app| {
                    app.dismiss_launcher();
                    match tool.as_str() {
                        "controls" => later(Duration::from_millis(180), App::open_controls),
                        "ocr" => later(Duration::from_millis(220), |app| app.start_tool("ocr")),
                        _ => later(Duration::from_millis(220), |app| app.start_tool("color")),
                    }
                })
            });
            ui.set_unread(self.unread_total() as i32);
            ventude_surface::set_activatable(ui.window(), true);
            ventude_surface::on_active_changed(ui.window(), |active| {
                if !active {
                    with_app(App::launcher_lost_focus);
                }
            });
            self.launcher.ui = Some(ui);
        }
        self.launcher.ui.as_ref().map(|u| u.clone_strong())
    }

    /// Abre o Lançador (com texto já digitado ou numa página).
    pub fn open_launcher(&mut self, text: &str, page: &str) {
        let Some(ui) = self.launcher_ui() else { return };
        self.seed_start_pins();
        self.launcher.armed = None;
        self.launcher.power_armed = None;
        self.launcher.windows = ventude_win::taskbar::list_windows(std::process::id())
            .into_iter()
            .map(|w| OpenWindow { hwnd: w.hwnd, app: ventude_win::process::app_name(&w.exe), title: w.title, exe: w.exe })
            .collect();
        let tips = self.store.as_ref().and_then(|s| s.meta(TIPS_KEY).ok().flatten()).is_none_or(|v| v != "1");
        ui.set_show_tips(tips);
        ui.set_person(apps::first_name(&super::display_name()).into());
        ui.set_status(Default::default());
        self.launcher_pins();
        self.launcher_recent();
        ui.invoke_set_query(text.into());
        self.launcher.page = if text.trim().is_empty() { "home".into() } else { "results".into() };
        self.launcher_typed(text);
        if !page.is_empty() && text.trim().is_empty() {
            self.launcher_page(page);
        }
        ui.set_page(self.launcher.page.as_str().into());
        self.place_launcher(&ui);
        let _ = ui.show();
        ventude_surface::raise(ui.window());
        activate(ui.window());
        ui.invoke_focus_input();
        self.dock_launcher_state();
    }

    pub fn toggle_launcher(&mut self) {
        if self.launcher.visible() {
            self.dismiss_launcher();
        } else {
            self.open_launcher("", "");
        }
    }

    pub fn dismiss_launcher(&mut self) {
        if self.launcher.page == "notifications" {
            self.left_notices_page();
        }
        if let Some(ui) = self.launcher.ui.as_ref() {
            let _ = ui.hide();
        }
        self.launcher.armed = None;
        self.launcher.power_armed = None;
        self.dock_launcher_state();
    }

    fn launcher_lost_focus(&mut self) {
        // O nosso menu de botão direito pega o foco: o Lançador fica.
        if self.menu.as_ref().is_some_and(|m| m.window().is_visible()) || test_dir().is_some() {
            return;
        }
        self.dismiss_launcher();
    }

    /// Centralizado no monitor do mouse, com a borda de baixo acima da Doca.
    fn place_launcher(&self, ui: &Launcher) {
        let (cx, cy) = ventude_win::taskbar::cursor_pos();
        let monitors = ventude_surface::monitors();
        let Some(m) = monitors
            .iter()
            .find(|m| cx >= m.rect.0 && cx < m.rect.0 + m.rect.2 && cy >= m.rect.1 && cy < m.rect.1 + m.rect.3)
            .or(monitors.first())
            .copied()
        else {
            return;
        };
        if test_dir().is_some() {
            ventude_surface::place(ui.window(), -32000, 0, LAUNCHER_SIZE.0, LAUNCHER_SIZE.1);
            return;
        }
        let s = m.scale;
        let (mx, my, mw, mh) = m.rect;
        let (w, h) = ((LAUNCHER_SIZE.0 * s) as i32, (LAUNCHER_SIZE.1 * s) as i32);
        let x = mx + (mw - w) / 2;
        let bottom = my + mh - (80.0 * s) as i32 - h;
        let top = my + (56.0 * s) as i32;
        ventude_surface::place(ui.window(), x, bottom.max(top), LAUNCHER_SIZE.0, LAUNCHER_SIZE.1);
    }

    /// Primeira vez: fixa os apps mais comuns (como no Python).
    fn seed_start_pins(&mut self) {
        let Some(store) = self.store.as_ref() else { return };
        if store.meta(START_SEED).ok().flatten().is_some() {
            return;
        }
        let apps = self.launcher.finder.apps();
        if apps.is_empty() {
            return;
        }
        let names: Vec<&str> = apps.iter().map(|e| e.name.as_str()).collect();
        for name in apps::pick_start_seeds(names, 12) {
            if let Some(e) = apps.iter().find(|e| e.name == name) {
                let _ = store.add_pin("start", &e.kind, &e.name, &e.path, false);
            }
        }
        let _ = store.set_meta(START_SEED, "1");
    }

    fn context(&self) -> (Vec<&'static str>, bool) {
        let tabs: Vec<&'static str> = ["home", "limits", "hardware", "audio", "agenda", "tasks", "weather", "market", "news"]
            .into_iter()
            .filter(|k| *k == "home" || self.settings.module_enabled(k))
            .collect();
        (tabs, self.countdown.state.is_some())
    }

    pub fn launcher_typed(&mut self, text: &str) {
        let l = &mut self.launcher;
        l.query = text.to_string();
        l.armed = None;
        if text.trim().is_empty() {
            if l.page == "results" {
                l.page = "home".into();
            }
        } else if l.page != "results" {
            l.page = "results".into();
        }
        if let Some(ui) = l.ui.as_ref() {
            ui.set_page(l.page.as_str().into());
        }
        if let Some(q) = command::wants_entries(text) {
            l.seq += 1;
            l.finder.query(l.seq, &q, RESULT_LIMIT * 2);
            if let Some(ui) = l.ui.as_ref() {
                ui.set_searching(true);
            }
        } else {
            l.entries.clear();
            l.entries_seq = l.seq;
            if let Some(ui) = l.ui.as_ref() {
                ui.set_searching(false);
            }
        }
        self.render_results(true);
    }

    pub fn launcher_entries(&mut self, seq: u64, entries: Vec<Entry>) {
        if seq != self.launcher.seq {
            return; // chegou atrasada: já digitaram outra coisa
        }
        self.launcher.entries = entries;
        self.launcher.entries_seq = seq;
        if let Some(ui) = self.launcher.ui.as_ref() {
            ui.set_searching(false);
        }
        self.render_results(true);
    }

    fn render_results(&mut self, reset_selection: bool) {
        let (tabs, timer_running) = self.context();
        let pins = self.store.as_ref().and_then(|s| s.pins("start").ok()).unwrap_or_default();
        let shortcuts = self.store.as_ref().and_then(|s| s.shortcuts().ok()).unwrap_or_default();
        let windows = std::mem::take(&mut self.launcher.windows);
        let ctx = Context {
            pins: &pins,
            shortcuts: &shortcuts,
            tabs: &tabs,
            timer_running,
            power_pending: self.power_pending,
            windows: &windows,
            today: None,
        };
        let query = self.launcher.query.clone();
        let entries = std::mem::take(&mut self.launcher.entries);
        let results = if query.trim().is_empty() { Vec::new() } else { command::commands(&query, &entries, &ctx, RESULT_LIMIT) };
        self.launcher.entries = entries;
        self.launcher.windows = windows;
        let rows = group(&results);
        let mut items = Vec::with_capacity(rows.len());
        let mut source = Vec::with_capacity(rows.len());
        let mut icons = Vec::with_capacity(rows.len());
        for (idx, header) in rows {
            match idx {
                None => {
                    items.push(LaunchItem { header: true, section: header.into(), ..Default::default() });
                    source.push(None);
                    icons.push(String::new());
                }
                Some(i) => {
                    let c = &results[i];
                    let (key, image) = self.launcher.image(c.kind, &c.path);
                    items.push(LaunchItem {
                        key: format!("r:{i}").into(),
                        title: c.title.as_str().into(),
                        subtitle: c.subtitle.as_str().into(),
                        section: c.section.into(),
                        header: false,
                        icon: c.icon.into(),
                        has_image: image.is_some(),
                        image: image.unwrap_or_default(),
                        ctrl: ctrl_icon(c).into(),
                        shift: shift_icon(c).into(),
                        danger: c.confirm,
                    });
                    source.push(Some(i));
                    icons.push(key);
                }
            }
        }
        self.launcher.results = results;
        self.launcher.results_model.set_vec(items);
        self.launcher.result_rows = Rows { source, icon: icons };
        if let Some(ui) = self.launcher.ui.as_ref()
            && reset_selection
        {
            ui.set_selected(if self.launcher.result_rows.source.len() > 1 { 1 } else { 0 });
        }
    }

    pub fn launcher_pins(&mut self) {
        let pins = self.store.as_ref().and_then(|s| s.pins("start").ok()).unwrap_or_default();
        let mut tiles = Vec::new();
        let mut icons = Vec::new();
        for p in &pins {
            let path = if p.kind == "uwp" { format!("shell:AppsFolder\\{}", p.target) } else { p.target.clone() };
            let (key, image) = self.launcher.image(&p.kind, &path);
            let icon = match p.kind.as_str() {
                "url" => "globe",
                "folder" => "folder",
                "system" => "settings",
                _ => "apps",
            };
            tiles.push(Tile {
                key: format!("pin:{}", p.id).into(),
                title: p.label.as_str().into(),
                icon: icon.into(),
                has_image: image.is_some(),
                image: image.unwrap_or_default(),
            });
            icons.push(key);
        }
        self.launcher.pins = pins;
        self.launcher.pins_model.set_vec(tiles);
        self.launcher.pin_icons = icons;
    }

    /// "Continuar": o que você abriu pelo Ventude e os recentes do Windows (lidos numa thread).
    fn launcher_recent(&mut self) {
        self.apply_recent(Vec::new());
        std::thread::spawn(|| {
            let _com = ventude_win::com::ComApartment::sta();
            let files = recent_files(8);
            on_ui(move |app| app.apply_recent(files));
        });
    }

    fn apply_recent(&mut self, files: Vec<RecentEntry>) {
        let mut out: Vec<RecentEntry> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        if let Some(store) = self.store.as_ref() {
            for l in store.launches(8).unwrap_or_default() {
                if l.kind == "web" || !seen.insert(l.target.to_lowercase()) {
                    continue;
                }
                out.push(RecentEntry { label: l.label, kind: l.kind, target: l.target, ts: l.ts });
            }
        }
        for f in files {
            if seen.insert(f.target.to_lowercase()) {
                out.push(f);
            }
        }
        out.sort_by(|a, b| b.ts.partial_cmp(&a.ts).unwrap_or(std::cmp::Ordering::Equal));
        out.truncate(4);
        let now = chrono::Local::now().timestamp() as f64;
        let mut items = Vec::new();
        let mut icons = Vec::new();
        for (i, r) in out.iter().enumerate() {
            let path = if r.kind == "uwp" { format!("shell:AppsFolder\\{}", r.target) } else { r.target.clone() };
            let (key, image) = self.launcher.image(&r.kind, &path);
            let icon = match r.kind.as_str() {
                "url" => "globe",
                "folder" | "project" => "folder",
                "system" => "settings",
                "file" => "file",
                _ => "apps",
            };
            items.push(RecentItem {
                key: format!("recent:{i}").into(),
                title: r.label.as_str().into(),
                detail: apps::relative_time(r.ts, now).into(),
                icon: icon.into(),
                has_image: image.is_some(),
                image: image.unwrap_or_default(),
            });
            icons.push(key);
        }
        self.launcher.recent = out;
        self.launcher.recent_model.set_vec(items);
        self.launcher.recent_icons = icons;
    }

    fn launcher_apps(&mut self) {
        let mut apps = self.launcher.finder.apps();
        let mut categories: Vec<&'static str> = vec!["Todos"];
        for c in apps::category_order() {
            if apps.iter().any(|e| apps::category(&e.name, &e.path) == c) {
                categories.push(c);
            }
        }
        if !categories.contains(&self.launcher.category.as_str()) {
            self.launcher.category = "Todos".into();
        }
        let category = self.launcher.category.clone();
        if category != "Todos" {
            apps.retain(|e| apps::category(&e.name, &e.path) == category);
        }
        apps.sort_by(|a, b| a.key.cmp(&b.key));
        apps.dedup_by(|a, b| a.key == b.key);
        let mut items = Vec::new();
        let mut rows = Rows::default();
        let mut letter = String::new();
        for (i, e) in apps.iter().enumerate() {
            let first = e.name.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
            let first = if first.chars().all(char::is_alphabetic) { first } else { "#".into() };
            if first != letter {
                letter = first.clone();
                items.push(LaunchItem { header: true, section: first.into(), ..Default::default() });
                rows.source.push(None);
                rows.icon.push(String::new());
            }
            let path = if e.kind == "uwp" { format!("shell:AppsFolder\\{}", e.path) } else { e.path.clone() };
            let (key, image) = self.launcher.image(&e.kind, &path);
            items.push(LaunchItem {
                key: format!("app:{i}").into(),
                title: e.name.as_str().into(),
                icon: "apps".into(),
                has_image: image.is_some(),
                image: image.unwrap_or_default(),
                ..Default::default()
            });
            rows.source.push(Some(i));
            rows.icon.push(key);
        }
        self.launcher.apps = apps;
        self.launcher.apps_model.set_vec(items);
        self.launcher.app_rows = rows;
        if let Some(ui) = self.launcher.ui.as_ref() {
            let model: Vec<slint::SharedString> = categories.into_iter().map(Into::into).collect();
            ui.set_categories(super::model(model));
            ui.set_category(self.launcher.category.as_str().into());
        }
    }

    fn launcher_category(&mut self, category: &str) {
        self.launcher.category = category.to_string();
        self.launcher_apps();
    }

    fn launcher_page(&mut self, page: &str) {
        if self.launcher.page == "notifications" && page != "notifications" {
            self.left_notices_page();
        }
        self.launcher.page = page.to_string();
        self.launcher.power_armed = None;
        match page {
            "apps" => {
                self.launcher.finder.rescan();
                self.launcher_apps();
                if !self.launcher.finder.ready() {
                    self.launcher_status("Procurando os apps instalados…");
                }
            }
            "power" => self.launcher_power_buttons(),
            "background" => {
                self.render_background();
                self.load_background();
            }
            "notifications" => self.open_notices_page(),
            "home" => {
                self.launcher_pins();
                if let Some(ui) = self.launcher.ui.as_ref()
                    && !ui.get_page().is_empty()
                    && !self.launcher.query.trim().is_empty()
                {
                    ui.invoke_set_query(Default::default());
                    self.launcher.query.clear();
                }
            }
            _ => {}
        }
        if let Some(ui) = self.launcher.ui.as_ref() {
            ui.set_page(page.into());
            ui.invoke_focus_input();
        }
        self.dock_launcher_state();
    }

    fn launcher_power_buttons(&mut self) {
        let armed = self.launcher.power_armed.filter(|(_, at)| at.elapsed() < CONFIRM_FOR).map(|(k, _)| k);
        let buttons: Vec<PowerButton> = ventude_win::power::available(self.power_pending)
            .into_iter()
            .map(|a| PowerButton {
                key: a.key.into(),
                title: a.title.into(),
                icon: a.icon.into(),
                danger: a.destructive,
                armed: armed == Some(a.key),
            })
            .collect();
        if let Some(ui) = self.launcher.ui.as_ref() {
            ui.set_power(super::model(buttons));
        }
    }

    fn launcher_power(&mut self, key: &str) {
        let Some(action) = ventude_win::power::by_key(key) else { return };
        let armed = self.launcher.power_armed.is_some_and(|(k, at)| k == action.key && at.elapsed() < CONFIRM_FOR);
        if action.destructive && !armed {
            self.launcher.power_armed = Some((action.key, Instant::now()));
            self.launcher_power_buttons();
            return;
        }
        self.dismiss_launcher();
        let msg = self.run_action(Action::Power(action.key));
        self.launcher_status(&msg);
    }

    /// Mensagem curta no rodapé (ou na ilha, se o Lançador já fechou).
    pub fn launcher_status(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.launcher.visible() {
            if let Some(ui) = self.launcher.ui.as_ref() {
                ui.set_status(text.into());
            }
            self.launcher.status_until = Some(Instant::now() + Duration::from_secs(4));
        } else {
            self.show_toast("check", text);
        }
    }

    pub fn launcher_tick(&mut self) {
        if self.launcher.status_until.is_some_and(|t| Instant::now() >= t) {
            self.launcher.status_until = None;
            if let Some(ui) = self.launcher.ui.as_ref() {
                ui.set_status(Default::default());
            }
        }
        if self.launcher.power_armed.is_some_and(|(_, at)| at.elapsed() >= CONFIRM_FOR) {
            self.launcher.power_armed = None;
            if self.launcher.page == "power" {
                self.launcher_power_buttons();
            }
        }
    }

    /// O que uma chave de linha representa: (tipo, alvo, rótulo).
    fn launcher_item(&self, key: &str) -> Option<(String, String, String)> {
        let (prefix, rest) = key.split_once(':')?;
        let i: i64 = rest.parse().ok()?;
        match prefix {
            "r" => {
                let c = self.launcher.results.get(i as usize)?;
                let kind = if c.kind == "project" { "folder" } else { c.kind };
                Some((kind.into(), c.target.clone(), c.title.clone()))
            }
            "pin" => self.launcher.pins.iter().find(|p| p.id == i).map(|p| (p.kind.clone(), p.target.clone(), p.label.clone())),
            "recent" => self.launcher.recent.get(i as usize).map(|r| (r.kind.clone(), r.target.clone(), r.label.clone())),
            "app" => self.launcher.apps.get(i as usize).map(|e| (e.kind.clone(), e.path.clone(), e.name.clone())),
            _ => None,
        }
    }

    fn launcher_activate(&mut self, key: &str, variant: &str) {
        if let Some(rest) = key.strip_prefix("r:") {
            let Ok(i) = rest.parse::<usize>() else { return };
            let Some(c) = self.launcher.results.get(i).cloned() else { return };
            let action = match variant {
                "ctrl" => c.ctrl.clone().unwrap_or(c.run.clone()),
                "shift" => c.shift.clone().unwrap_or(c.run.clone()),
                _ => c.run.clone(),
            };
            if c.confirm && variant.is_empty() {
                let armed = self.launcher.armed.is_some_and(|(k, at)| k == i && at.elapsed() < CONFIRM_FOR);
                if !armed {
                    self.launcher.armed = Some((i, Instant::now()));
                    self.launcher_status(&format!("{}: Enter de novo para confirmar", c.title));
                    return;
                }
            }
            self.launcher.armed = None;
            let keeps_open = matches!(action, Action::Copy(_));
            if !keeps_open {
                self.dismiss_launcher();
            }
            let msg = self.run_action(action);
            self.launcher_status(&msg);
            return;
        }
        let Some((kind, target, label)) = self.launcher_item(key) else { return };
        self.dismiss_launcher();
        let msg = self.run_action(Action::Open { kind, target, label });
        self.launcher_status(&msg);
    }

    fn launcher_context(&mut self, kind: &str, key: &str) {
        if kind == "background" {
            return self.background_menu(key);
        }
        let Some((item_kind, target, label)) = self.launcher_item(key) else { return };
        if target.is_empty() {
            return;
        }
        let item = |key: &str, label: &str, icon: &str| MenuItem { key: key.into(), label: label.into(), icon: icon.into(), danger: false, separator: false };
        let pinned = self.store.as_ref().and_then(|s| s.pins("start").ok()).unwrap_or_default().iter().any(|p| p.target.eq_ignore_ascii_case(&target));
        let docked = self.store.as_ref().and_then(|s| s.pins("taskbar").ok()).unwrap_or_default().iter().any(|p| p.target.eq_ignore_ascii_case(&target));
        let pinnable = matches!(item_kind.as_str(), "app" | "uwp" | "folder" | "file" | "system" | "url");
        let mut items = vec![item("open", "Abrir", "external")];
        if pinnable {
            items.push(item("pin", if pinned { "Desafixar do Lançador" } else { "Fixar no Lançador" }, "pin"));
            items.push(item("dock", if docked { "Desafixar da Doca" } else { "Fixar na Doca" }, "dock"));
        }
        let is_path = matches!(item_kind.as_str(), "app" | "folder" | "file") && std::path::Path::new(&target).exists();
        if item_kind == "app" && is_path {
            items.push(item("admin", "Executar como administrador", "shield"));
        }
        if is_path {
            items.push(item("reveal", "Mostrar na pasta", "folder-open"));
            items.push(item("copy", "Copiar caminho", "copy"));
        }
        if item_kind == "folder" && is_path {
            items.push(item("terminal", "Abrir no Terminal", "terminal"));
            items.push(item("agent", "Abrir o agente aqui", "spark"));
        }
        if kind == "recent" {
            items.push(MenuItem { separator: true, ..Default::default() });
            items.push(MenuItem { key: "forget".into(), label: "Remover de Continuar".into(), icon: "close".into(), danger: true, separator: false });
        }
        self.menu_ctx = MenuCtx::Launcher { kind: item_kind, target, label };
        let (x, y) = ventude_win::taskbar::cursor_pos();
        self.show_popup(items, "", x, y, false);
    }

    /// Ação escolhida no menu de botão direito do Lançador.
    pub fn launcher_menu_action(&mut self, action: &str, kind: String, target: String, label: String) {
        let explorer = self.explorer_exe();
        let msg = match action {
            "open" => {
                self.dismiss_launcher();
                self.run_action(Action::Open { kind, target, label })
            }
            "pin" | "dock" => {
                let place = if action == "pin" { "start" } else { "taskbar" };
                let msg = self.toggle_pin(place, &kind, &label, &target);
                // Fixou na Doca: o ícone voa do menu até o lugar dele.
                if msg == "Fixado na Doca"
                    && let (_, Some(image)) = self.launcher.image(&kind, &target)
                {
                    let from = ventude_win::dwm::cursor_pos();
                    later(Duration::from_millis(120), move |app| app.fly_to_dock(&target, image, from));
                }
                msg
            }
            "admin" => {
                self.dismiss_launcher();
                match ventude_win::launch::run_as_admin(&target, 0) {
                    Ok(()) => format!("Abrindo {label} como administrador"),
                    Err(e) => format!("Não deu: {e}"),
                }
            }
            "reveal" => {
                self.dismiss_launcher();
                match command::reveal(&target, explorer.as_deref()) {
                    Ok(()) => String::new(),
                    Err(e) => format!("Não deu para abrir a pasta: {e}"),
                }
            }
            "copy" => {
                ventude_win::clipboard::set_text(&target);
                "Caminho copiado".into()
            }
            "terminal" => {
                self.dismiss_launcher();
                self.run_action(Action::Terminal(target))
            }
            "agent" => {
                self.dismiss_launcher();
                self.run_action(Action::Agent(target))
            }
            "bg-close" | "bg-kill" => self.background_close(&target, &label, action == "bg-kill"),
            "forget" => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.forget_launch(&target);
                }
                self.launcher_recent();
                String::new()
            }
            _ => String::new(),
        };
        if self.launcher.visible() {
            self.launcher_pins();
            if let Some(ui) = self.launcher.ui.as_ref() {
                activate(ui.window());
            }
        }
        self.launcher_status(&msg);
    }

    /// Fixa ou desafixa no Lançador ("start") ou na Doca ("taskbar").
    pub fn toggle_pin(&mut self, place: &str, kind: &str, label: &str, target: &str) -> String {
        let Some(store) = self.store.as_ref() else { return String::new() };
        let kind = if matches!(kind, "app" | "uwp" | "folder" | "file" | "url" | "system") { kind } else { "app" };
        let existing = store.pins(place).unwrap_or_default().into_iter().find(|p| p.target.eq_ignore_ascii_case(target));
        let msg = match existing {
            Some(pin) => {
                let _ = store.remove_pin(pin.id);
                if place == "start" { "Desafixado do Lançador" } else { "Desafixado da Doca" }
            }
            None => {
                let _ = store.add_pin(place, kind, label, target, false);
                if place == "start" { "Fixado no Lançador" } else { "Fixado na Doca" }
            }
        };
        self.pins_changed();
        msg.into()
    }

    /// Chegou um ícone: atualiza só as linhas que usam essa chave.
    pub fn launcher_icon(&mut self, req: Request, rgba: Option<Rgba>) {
        let l = &mut self.launcher;
        l.pending.remove(&req.key);
        let Some(rgba) = rgba else { return };
        let image = rgba_image(&rgba);
        l.images.insert(req.key.clone(), image.clone());
        self.pages_icon(&req.key, &image);
        self.mixer_icon(&req.key, &image);
        let l = &mut self.launcher;
        for (row, key) in l.result_rows.icon.iter().enumerate() {
            if *key == req.key
                && let Some(mut item) = l.results_model.row_data(row)
            {
                item.image = image.clone();
                item.has_image = true;
                l.results_model.set_row_data(row, item);
            }
        }
        for (row, key) in l.app_rows.icon.iter().enumerate() {
            if *key == req.key
                && let Some(mut item) = l.apps_model.row_data(row)
            {
                item.image = image.clone();
                item.has_image = true;
                l.apps_model.set_row_data(row, item);
            }
        }
        for (row, key) in l.pin_icons.iter().enumerate() {
            if *key == req.key
                && let Some(mut item) = l.pins_model.row_data(row)
            {
                item.image = image.clone();
                item.has_image = true;
                l.pins_model.set_row_data(row, item);
            }
        }
        for (row, key) in l.recent_icons.iter().enumerate() {
            if *key == req.key
                && let Some(mut item) = l.recent_model.row_data(row)
            {
                item.image = image.clone();
                item.has_image = true;
                l.recent_model.set_row_data(row, item);
            }
        }
        self.dock_icon(&req.key, &image);
    }
}

/// Arquivos e pastas abertos recentemente no Windows (atalhos da pasta Recentes).
fn recent_files(limit: usize) -> Vec<RecentEntry> {
    let Some(dir) = ventude_win::folders::recent_dir() else { return Vec::new() };
    let Ok(read) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut links: Vec<(f64, std::path::PathBuf)> = read
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| {
            let modified = e.metadata().ok()?.modified().ok()?;
            let ts = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
            Some((ts, e.path()))
        })
        .collect();
    links.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (ts, link) in links {
        if out.len() >= limit {
            break;
        }
        let Some(target) = ventude_win::shortcut::resolve(&link.to_string_lossy()) else { continue };
        let path = std::path::Path::new(&target);
        if !path.exists() || !seen.insert(target.to_lowercase()) {
            continue;
        }
        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| target.clone());
        out.push(RecentEntry { label, kind: if path.is_dir() { "folder".into() } else { "file".into() }, target, ts });
    }
    out
}

/// Atrasa uma chamada (sem segurar o App).
pub fn later(after: Duration, f: impl FnOnce(&mut App) + 'static) {
    Timer::single_shot(after, move || with_app(f));
}
