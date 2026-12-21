//! Doca do Ventude no lugar da barra de tarefas: esconde a barra do Windows (com marcador em disco
//! para restaurar depois de uma queda), uma Doca por monitor, janelas abertas lidas numa thread,
//! desvio das janelas, menu de botão direito e Win + número. Porta de `ui/shell/controller.py` e
//! `dock.py`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Model, VecModel};
use ventude_win::taskbar::{self, Rect, TaskbarHider, WindowInfo};

use super::launcher::later;
use super::{App, MenuCtx, on_ui, test_dir, with_app};
use crate::dock_model::{self as model, DockItem, DodgeState};
use crate::{Dock, DockSlot, MenuItem};

#[path = "previews.rs"]
mod previews;
pub use previews::PreviewState;

const TASKBAR_SEED: &str = "shell_taskbar_seeded";
const ORDER_KEY: &str = "dock_unpinned_order";
const WINDOWS_EVERY: Duration = Duration::from_millis(450);
const PEEK_FOR: Duration = Duration::from_secs(12);
const HOVER_GRACE: Duration = Duration::from_millis(800);

struct DockWin {
    ui: Dock,
    /// Monitor físico (esquerda, topo, direita, baixo) e a posição da janela.
    monitor: Rect,
    origin: (i32, i32),
    scale: f32,
    slid: bool,
    edge_revealed: bool,
    last_inside: Option<Instant>,
    items: Vec<DockItem>,
    model: std::rc::Rc<VecModel<DockSlot>>,
    icons: Vec<String>,
}

pub struct DockState {
    wins: Vec<DockWin>,
    hider: TaskbarHider,
    items: Vec<DockItem>,
    windows: Vec<WindowInfo>,
    order: Vec<String>,
    worker: Option<(Sender<()>, Arc<AtomicBool>)>,
    timer: Option<slint::Timer>,
    pub menu_open: bool,
    peek_until: Option<Instant>,
    hwnd_icons: HashMap<isize, Image>,
}

fn marker() -> std::path::PathBuf {
    ventude_core::paths::app_data_dir().join("barra-escondida.json")
}

/// Depois de uma queda: põe a barra do Windows de volta (chamado no gancho de pânico também).
pub fn recover_taskbar() {
    let mut hider = TaskbarHider::new(marker());
    if hider.recover() {
        log::info!("barra do Windows restaurada (marcador de uma sessão anterior)");
    }
}

fn icon_for(kind: &str) -> &'static str {
    match kind {
        "url" => "globe",
        "folder" => "folder",
        "file" => "file",
        "system" => "settings",
        _ => "apps",
    }
}

pub fn icon_path(item: &DockItem) -> String {
    if item.kind == "uwp" { format!("shell:AppsFolder\\{}", item.target) } else { item.target.clone() }
}

/// Janelas abertas lidas numa thread própria (COM em STA): só avisa a interface quando algo muda.
fn spawn_worker() -> (Sender<()>, Arc<AtomicBool>) {
    let (tx, rx): (Sender<()>, Receiver<()>) = channel();
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    let _ = std::thread::Builder::new().name("doca-janelas".into()).spawn(move || {
        let _com = ventude_win::ComApartment::sta();
        let own = std::process::id();
        let mut last: Vec<WindowInfo> = Vec::new();
        let mut first = true;
        while flag.load(Ordering::Relaxed) {
            let windows = taskbar::list_windows(own);
            if first || windows != last {
                first = false;
                last = windows.clone();
                on_ui(move |app| app.dock_windows(windows));
            }
            match rx.recv_timeout(WINDOWS_EVERY) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            while rx.try_recv().is_ok() {}
        }
    });
    (tx, running)
}

impl DockState {
    pub fn new() -> Self {
        Self {
            wins: Vec::new(),
            hider: TaskbarHider::new(marker()),
            items: Vec::new(),
            windows: Vec::new(),
            order: Vec::new(),
            worker: None,
            timer: None,
            menu_open: false,
            peek_until: None,
            hwnd_icons: HashMap::new(),
        }
    }

    pub fn active(&self) -> bool {
        !self.wins.is_empty()
    }

    fn poke(&self) {
        if let Some((tx, _)) = self.worker.as_ref() {
            let _ = tx.send(());
        }
    }

    pub fn windows(&self) -> Vec<&slint::Window> {
        self.wins.iter().map(|w| w.ui.window()).collect()
    }
}

impl App {
    pub fn dock_wanted(&self) -> bool {
        if test_dir().is_some() {
            return std::env::var("VENTUDE_TEST_OPEN").is_ok_and(|v| v.contains("dock"));
        }
        self.settings.replace_taskbar
    }

    /// Liga ou desliga a Doca conforme os Ajustes (chamado ao abrir e quando os Ajustes mudam).
    pub fn sync_dock(&mut self) {
        if !self.dock_wanted() {
            self.restore_dock();
            return;
        }
        self.seed_taskbar_pins();
        if self.dock.order.is_empty() {
            self.dock.order = self
                .store
                .as_ref()
                .and_then(|s| s.meta(ORDER_KEY).ok().flatten())
                .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
                .unwrap_or_default();
        }
        self.ensure_docks();
        if test_dir().is_none() {
            let reserve = self.dock_reserve();
            if !self.dock.hider.hidden {
                if self.dock.hider.hide(&reserve) {
                    later(Duration::from_millis(150), move |app| app.dock.hider.reassert(true));
                    later(Duration::from_millis(500), move |app| app.dock.hider.reassert(true));
                } else {
                    log::warn!("Barra do Windows não encontrada: a Doca aparece mesmo assim");
                }
            } else {
                self.dock.hider.apply_work_areas(&reserve);
            }
        }
        if self.dock.worker.is_none() {
            self.dock.worker = Some(spawn_worker());
        }
        if self.dock.timer.is_none() {
            let timer = slint::Timer::default();
            timer.start(slint::TimerMode::Repeated, Duration::from_millis(150), || with_app(App::dock_tick));
            self.dock.timer = Some(timer);
        }
        self.render_dock();
    }

    /// Sempre seguro: barra do Windows de volta, Docas fora.
    pub fn restore_dock(&mut self) {
        self.dock.timer = None;
        if let Some((_, running)) = self.dock.worker.take() {
            running.store(false, Ordering::Relaxed);
        }
        if test_dir().is_none() && (self.dock.hider.hidden || marker().exists()) {
            self.dock.hider.restore();
        }
        for w in self.dock.wins.drain(..) {
            let _ = w.ui.hide();
        }
    }

    /// Pixels livres embaixo de cada monitor (só no modo "Sempre visível").
    fn dock_reserve(&self) -> impl Fn(Rect) -> i32 + use<> {
        let always = self.settings.dock_mode == "sempre";
        move |monitor: Rect| {
            if !always {
                return 0;
            }
            let scale = ventude_surface::scale_at(monitor.0 + 1, monitor.1 + 1);
            (model::RESERVE_H * scale).round() as i32
        }
    }

    /// Uma Doca por monitor (ou só no principal).
    fn ensure_docks(&mut self) {
        let mut monitors = ventude_surface::monitors();
        if !self.settings.taskbar_all_monitors || test_dir().is_some() {
            monitors.truncate(1);
        }
        let wanted: Vec<Rect> = monitors.iter().map(|m| (m.rect.0, m.rect.1, m.rect.0 + m.rect.2, m.rect.1 + m.rect.3)).collect();
        let current: Vec<Rect> = self.dock.wins.iter().map(|w| w.monitor).collect();
        if wanted != current {
            for w in self.dock.wins.drain(..) {
                let _ = w.ui.hide();
            }
            for (index, m) in monitors.iter().enumerate() {
                let Ok(ui) = Dock::new() else { continue };
                let slots = std::rc::Rc::new(VecModel::default());
                ui.set_slots(slots.clone().into());
                ui.on_clicked(move |key| with_app(move |app| app.dock_clicked(index, &key, false)));
                ui.on_middle_clicked(move |key| with_app(move |app| app.dock_clicked(index, &key, true)));
                ui.on_menu(move |key, _x, _y| with_app(move |app| app.dock_menu(index, &key)));
                ui.on_start_clicked(|| with_app(App::toggle_launcher));
                ui.on_end_clicked(|page| with_app(move |app| app.dock_end(&page)));
                ui.on_hovered(move |key| with_app(move |app| app.dock_hovered(index, &key)));
                ui.on_reorder(move |key, target| with_app(move |app| app.dock_reorder(index, &key, target)));
                self.dock.wins.push(DockWin {
                    ui,
                    monitor: wanted[index],
                    origin: (m.rect.0, m.rect.1),
                    scale: m.scale,
                    slid: false,
                    edge_revealed: false,
                    last_inside: None,
                    items: Vec::new(),
                    model: slots,
                    icons: Vec::new(),
                });
            }
        }
        for (index, (w, m)) in self.dock.wins.iter_mut().zip(monitors.iter()).enumerate() {
            let width = m.rect.2 as f32 / m.scale;
            let height = (model::WINDOW_H * m.scale).round() as i32;
            let (x, y) = if test_dir().is_some() { (-32000, index as i32 * 200) } else { (m.rect.0, m.rect.1 + m.rect.3 - height) };
            w.origin = (x, y);
            w.scale = m.scale;
            ventude_surface::place(w.ui.window(), x, y, width, model::WINDOW_H);
            let _ = w.ui.show();
        }
        // O Lançador e o menu ficam acima da Doca.
        if let Some(ui) = self.launcher.ui()
            && ui.window().is_visible()
        {
            ventude_surface::raise(ui.window());
        }
    }

    /// Monitores mudaram (tela ligada/desligada, resolução).
    pub fn dock_display_changed(&mut self) {
        if !self.dock.active() {
            return;
        }
        self.ensure_docks();
        if test_dir().is_none() && self.dock.hider.hidden {
            let reserve = self.dock_reserve();
            self.dock.hider.apply_work_areas(&reserve);
        }
        self.render_dock();
    }

    /// Primeira vez: os mesmos fixados da barra do Windows.
    fn seed_taskbar_pins(&mut self) {
        let Some(store) = self.store.as_ref() else { return };
        if store.meta(TASKBAR_SEED).ok().flatten().is_some() {
            return;
        }
        let folder = std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
            .join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
        let resolve = |lnk: &str| ventude_win::shortcut::resolve(lnk);
        let families = HashMap::new();
        for (label, link) in model::windows_taskbar_pins(&folder) {
            let lower = label.to_lowercase();
            let (label, target) = if lower.contains("explorer") || lower.contains("explorador") {
                ("Explorador de Arquivos".to_string(), model::EXPLORER.to_string())
            } else {
                (label, link)
            };
            let pins = store.pins("taskbar").unwrap_or_default();
            if model::find_matching_pin(&pins, "app", &label, &target, &resolve, &families).is_none() {
                let _ = store.add_pin("taskbar", "app", &label, &target, false);
            }
        }
        if store.pins("taskbar").unwrap_or_default().is_empty() {
            let _ = store.add_pin("taskbar", "app", "Explorador de Arquivos", model::EXPLORER, false);
        }
        let _ = store.set_meta(TASKBAR_SEED, "1");
    }

    /// Chegaram as janelas abertas (da thread).
    fn dock_windows(&mut self, windows: Vec<WindowInfo>) {
        self.dock.windows = windows;
        self.rebuild_dock_items();
    }

    fn rebuild_dock_items(&mut self) {
        if !self.dock.active() {
            return;
        }
        let pins = self.store.as_ref().and_then(|s| s.pins("taskbar").ok()).unwrap_or_default();
        let apps = self.launcher.finder.apps();
        let families = model::store_families(apps.iter().map(|e| (e.kind.as_str(), e.path.as_str())));
        let resolve = |lnk: &str| ventude_win::shortcut::resolve(lnk);
        let name = |exe: &str| ventude_win::process::app_name(exe);
        // O nosso explorador agrupa com o Explorador de Arquivos fixado.
        let windows: Vec<WindowInfo> = self
            .dock
            .windows
            .iter()
            .map(|w| {
                if w.exe.to_lowercase().ends_with("ventude-explorer.exe") {
                    WindowInfo { exe: model::EXPLORER.into(), ..w.clone() }
                } else {
                    w.clone()
                }
            })
            .collect();
        let items = model::build_items(&pins, &windows, &families, &self.dock.order, &resolve, &name);
        let mut changed = false;
        for item in items.iter().filter(|i| !i.pinned()) {
            if !self.dock.order.contains(&item.key) {
                self.dock.order.push(item.key.clone());
                changed = true;
            }
        }
        if changed {
            if self.dock.order.len() > 200 {
                let extra = self.dock.order.len() - 200;
                self.dock.order.drain(..extra);
            }
            if let (Some(store), Ok(json)) = (self.store.as_ref(), serde_json::to_string(&self.dock.order)) {
                let _ = store.set_meta(ORDER_KEY, &json);
            }
        }
        self.dock.items = items;
        self.render_dock();
    }

    /// Ícone da janela (quando o app não tem caminho, como os elevados).
    fn hwnd_icon(&mut self, hwnd: isize) -> Option<Image> {
        if let Some(img) = self.dock.hwnd_icons.get(&hwnd) {
            return Some(img.clone());
        }
        let rgba = taskbar::window_icon(hwnd)?;
        let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba.pixels, rgba.width, rgba.height);
        let image = Image::from_rgba8_premultiplied(buffer);
        self.dock.hwnd_icons.insert(hwnd, image.clone());
        Some(image)
    }

    fn render_dock(&mut self) {
        let single = self.dock.wins.len() <= 1;
        let all = self.dock.items.clone();
        let launcher_open = self.launcher.visible();
        let page = self.launcher.page().to_string();
        for index in 0..self.dock.wins.len() {
            let monitor = self.dock.wins[index].monitor;
            let items = if single { all.clone() } else { model::split_by_monitor(&all, monitor) };
            let mut slots = Vec::with_capacity(items.len());
            let mut icons = Vec::with_capacity(items.len());
            for item in &items {
                let (key, mut image) = self.launcher.image(&item.kind, &icon_path(item));
                if image.is_none()
                    && item.target.is_empty()
                    && let Some(w) = item.windows.first()
                {
                    image = self.hwnd_icon(w.hwnd);
                }
                slots.push(DockSlot {
                    key: item.key.as_str().into(),
                    title: item.label.as_str().into(),
                    icon: icon_for(&item.kind).into(),
                    has_image: image.is_some(),
                    image: image.unwrap_or_default(),
                    pinned: item.pinned(),
                    running: !item.windows.is_empty(),
                    active: item.active(),
                    other: item.other_monitor,
                    windows: item.windows.len() as i32,
                    flash: false,
                });
                icons.push(key);
            }
            let pinned = items.iter().filter(|i| i.pinned()).count() as i32;
            let w = &mut self.dock.wins[index];
            // Mesma lista? Só troca o que mudou (sem piscar os ícones).
            if w.model.row_count() == slots.len() {
                for (row, slot) in slots.into_iter().enumerate() {
                    if w.model.row_data(row).as_ref() != Some(&slot) {
                        w.model.set_row_data(row, slot);
                    }
                }
            } else {
                w.model.set_vec(slots);
            }
            w.ui.set_pinned_count(pinned);
            w.ui.set_launcher_open(launcher_open);
            w.ui.set_launcher_page(page.as_str().into());
            w.items = items;
            w.icons = icons;
        }
    }

    /// Chegou um ícone (do Lançador): atualiza os botões que o usam.
    pub fn dock_icon(&mut self, key: &str, image: &Image) {
        for w in &self.dock.wins {
            for (row, k) in w.icons.iter().enumerate() {
                if k == key
                    && let Some(mut slot) = w.model.row_data(row)
                {
                    slot.image = image.clone();
                    slot.has_image = true;
                    w.model.set_row_data(row, slot);
                }
            }
        }
    }

    pub fn dock_pins_changed(&mut self) {
        self.rebuild_dock_items();
    }

    /// Lançador abriu/fechou ou trocou de página: o botão Iniciar e as pontas acompanham.
    /// As Docas abertas (uma por monitor).
    pub fn dock_uis(&self) -> Vec<crate::Dock> {
        self.dock.wins.iter().map(|w| w.ui.clone_strong()).collect()
    }

    pub fn dock_launcher_state(&mut self) {
        let open = self.launcher.visible();
        let page = self.launcher.page().to_string();
        for w in &self.dock.wins {
            w.ui.set_launcher_open(open);
            w.ui.set_launcher_page(page.as_str().into());
        }
    }

    /// No teste, nada mexe nas janelas de verdade de quem está usando o PC.
    fn window_action(&self, what: &str, f: impl FnOnce()) {
        if let Some(dir) = test_dir() {
            log::info!("teste: doca {what}");
            let _ = std::fs::write(dir.join("acao.txt"), format!("doca {what}"));
            return;
        }
        f();
    }

    fn dock_item(&self, index: usize, key: &str) -> Option<DockItem> {
        self.dock.wins.get(index)?.items.iter().find(|i| i.key == key).cloned()
    }

    fn dock_clicked(&mut self, index: usize, key: &str, new_instance: bool) {
        self.hide_preview();
        let Some(item) = self.dock_item(index, key) else { return };
        if let Some(m) = self.menu.as_ref() {
            let _ = m.hide();
        }
        if new_instance || item.windows.is_empty() {
            self.launch_dock_item(index, &item);
            return;
        }
        if item.windows.len() == 1 {
            let w = &item.windows[0];
            let hwnd = w.hwnd;
            if w.foreground && !w.minimized && !item.other_monitor {
                self.window_action(&format!("minimizar {hwnd}"), || taskbar::minimize(hwnd));
            } else {
                self.window_action(&format!("ativar {hwnd}"), || {
                    taskbar::activate(hwnd);
                });
            }
        } else {
            // Várias janelas: cada clique traz a próxima.
            let current = item.windows.iter().position(|w| w.foreground);
            let next = current.map(|c| (c + 1) % item.windows.len()).unwrap_or(0);
            let hwnd = item.windows[next].hwnd;
            self.window_action(&format!("ativar {hwnd}"), || {
                taskbar::activate(hwnd);
            });
        }
        later(Duration::from_millis(150), move |app| app.dock.poke());
    }

    fn launch_dock_item(&mut self, index: usize, item: &DockItem) {
        if !item.launchable() {
            return;
        }
        let msg = if test_dir().is_some() {
            self.window_action(&format!("abrir {}", item.target), || {});
            String::new()
        } else if item.kind == "app" && item.target.eq_ignore_ascii_case(model::EXPLORER) && let Some(exe) = self.explorer_exe() {
            // Explorador fixado com o explorador do Ventude ligado: abre o nosso.
            match std::process::Command::new(exe).spawn() {
                Ok(_) => String::new(),
                Err(e) => format!("Não deu para abrir o explorador: {e}"),
            }
        } else {
            let msg = self.open_saved(&item.kind, &item.target, &item.label);
            if msg.starts_with("Abrindo") { String::new() } else { msg }
        };
        if !msg.is_empty() {
            self.show_toast("alert", &msg);
        }
        if item.windows.is_empty()
            && let Some(w) = self.dock.wins.get(index)
        {
            w.ui.set_bouncing(item.key.as_str().into());
            later(Duration::from_millis(420), move |app| {
                if let Some(w) = app.dock.wins.get(index) {
                    w.ui.set_bouncing(Default::default());
                }
            });
        }
        later(Duration::from_millis(600), move |app| app.dock.poke());
    }

    /// Win + número: o N-ésimo item da Doca do monitor do mouse (Shift: nova janela).
    pub fn dock_slot(&mut self, number: u8, new_instance: bool) {
        let (cx, cy) = taskbar::cursor_pos();
        let index = self
            .dock
            .wins
            .iter()
            .position(|w| cx >= w.monitor.0 && cx < w.monitor.2 && cy >= w.monitor.1 && cy < w.monitor.3)
            .unwrap_or(0);
        let slot = if number == 0 { 9 } else { number as usize - 1 };
        let Some(key) = self.dock.wins.get(index).and_then(|w| w.items.get(slot)).map(|i| i.key.clone()) else { return };
        self.dock_clicked(index, &key, new_instance);
    }

    /// Controles abertos ou fechados: o botão da ponta da Doca acompanha.
    pub fn dock_controls_state(&self, open: bool) {
        for w in &self.dock.wins {
            w.ui.set_controls_open(open);
        }
    }

    fn dock_end(&mut self, page: &str) {
        if page == "controls" {
            let open = self.ui().is_some_and(|u| u.get_expanded() && u.get_controls());
            if open {
                if let Some(ui) = self.ui() {
                    ui.invoke_close_panel();
                }
            } else {
                if self.launcher.visible() {
                    self.dismiss_launcher();
                }
                self.open_controls();
            }
            return;
        }
        if self.launcher.visible() && self.launcher.page() == page {
            self.dismiss_launcher();
        } else {
            self.open_launcher("", page);
        }
    }

    fn dock_menu(&mut self, index: usize, key: &str) {
        self.hide_preview();
        let Some(item) = self.dock_item(index, key) else { return };
        let entry = |key: &str, label: &str, icon: &str| MenuItem { key: key.into(), label: label.into(), icon: icon.into(), danger: false, separator: false };
        let sep = || MenuItem { separator: true, ..Default::default() };
        let mut items = Vec::new();
        if item.launchable() {
            items.push(entry("new", "Abrir nova janela", "external"));
            items.push(entry("pin-dock", if item.pinned() { "Desafixar da Doca" } else { "Fixar na Doca" }, "pin"));
            let start = self.store.as_ref().and_then(|s| s.pins("start").ok()).unwrap_or_default();
            let resolve = |lnk: &str| ventude_win::shortcut::resolve(lnk);
            let in_start = model::find_matching_pin(&start, &item.kind, &item.label, &item.target, &resolve, &HashMap::new()).is_some();
            items.push(entry("pin-start", if in_start { "Desafixar do Lançador" } else { "Fixar no Lançador" }, "pin"));
        }
        let exe = item.windows.first().map(|w| w.exe.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| {
            if item.kind == "app" { ventude_win::shortcut::resolve(&item.target).unwrap_or_else(|| item.target.clone()) } else { String::new() }
        });
        if !exe.is_empty() && std::path::Path::new(&exe).exists() {
            items.push(entry("location", "Abrir local do arquivo", "folder-open"));
        }
        let lower = item.target.to_lowercase();
        if item.kind == "app" && (lower.ends_with(".exe") || lower.ends_with(".lnk")) {
            items.push(entry("admin", "Executar como administrador", "shield"));
        }
        if !item.windows.is_empty() {
            items.push(sep());
            if item.windows.len() == 1 {
                let max = item.windows[0].maximized;
                items.push(entry("maximize", if max { "Restaurar" } else { "Maximizar" }, if max { "restore" } else { "maximize" }));
                items.push(MenuItem { key: "close".into(), label: "Fechar janela".into(), icon: "close".into(), danger: true, separator: false });
            } else {
                let label = format!("Fechar todas as {} janelas", item.windows.len());
                items.push(MenuItem { key: "close".into(), label: label.into(), icon: "close".into(), danger: true, separator: false });
            }
        }
        items.push(sep());
        let mode = self.settings.dock_mode.clone();
        for (value, label) in [("esquivar", "Doca: esquivar janelas"), ("sempre", "Doca: sempre visível"), ("oculta", "Doca: oculta (mouse embaixo)")] {
            items.push(entry(&format!("mode:{value}"), label, if mode == value { "check" } else { "dot" }));
        }
        items.push(entry("peek", "Ver a barra do Windows (12 s)", "monitor"));
        items.push(entry("settings", "Ajustes do Shell", "settings"));
        self.menu_ctx = MenuCtx::Dock { index, key: item.key.clone() };
        self.dock.menu_open = true;
        let (x, y) = taskbar::cursor_pos();
        self.show_popup(items, &item.label, x, y, true);
    }

    /// Ação escolhida no menu de botão direito da Doca.
    pub fn dock_menu_action(&mut self, action: &str, index: usize, key: &str) {
        self.dock.menu_open = false;
        if let Some(mode) = action.strip_prefix("mode:") {
            self.settings.dock_mode = mode.to_string();
            if let Some(store) = self.store.as_ref() {
                let _ = store.set_setting("dock_mode", &serde_json::json!(mode));
            }
            self.sync_dock();
            return;
        }
        match action {
            "peek" => {
                self.window_action("mostrar a barra do Windows", || {});
                if test_dir().is_none() {
                    self.dock.hider.peek(true);
                    self.dock.peek_until = Some(Instant::now() + PEEK_FOR);
                }
                return;
            }
            "settings" => {
                self.open_settings();
                return;
            }
            _ => {}
        }
        let Some(item) = self.dock_item(index, key) else { return };
        match action {
            "new" => self.launch_dock_item(index, &item),
            "pin-dock" => {
                let msg = self.toggle_pin("taskbar", &item.kind, &item.label, &item.target);
                self.show_toast("pin", &msg);
            }
            "pin-start" => {
                let msg = self.toggle_pin("start", &item.kind, &item.label, &item.target);
                self.show_toast("pin", &msg);
            }
            "location" => {
                let exe = item.windows.first().map(|w| w.exe.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| {
                    ventude_win::shortcut::resolve(&item.target).unwrap_or_else(|| item.target.clone())
                });
                let explorer = self.explorer_exe();
                self.window_action(&format!("local {exe}"), || {
                    let _ = crate::command::reveal(&exe, explorer.as_deref());
                });
            }
            "admin" => {
                let target = item.target.clone();
                self.window_action(&format!("admin {target}"), || {
                    let _ = ventude_win::launch::run_as_admin(&target, 0);
                });
            }
            "maximize" => {
                if let Some(w) = item.windows.first() {
                    let hwnd = w.hwnd;
                    self.window_action(&format!("maximizar {hwnd}"), || taskbar::toggle_maximize(hwnd));
                }
            }
            "close" => {
                let hwnds: Vec<isize> = item.windows.iter().map(|w| w.hwnd).collect();
                self.window_action(&format!("fechar {hwnds:?}"), || {
                    for hwnd in hwnds {
                        taskbar::close(hwnd);
                    }
                });
            }
            _ => {}
        }
        later(Duration::from_millis(300), move |app| app.dock.poke());
    }

    /// A cada 150 ms: a barra do Windows segue escondida e cada Doca recua ou volta.
    fn dock_tick(&mut self) {
        if !self.dock.active() {
            return;
        }
        if test_dir().is_some() {
            return; // no teste a Doca fica sempre à mostra (fora da tela)
        }
        if let Some(until) = self.dock.peek_until {
            if Instant::now() < until {
                return;
            }
            self.dock.peek_until = None;
            self.dock.hider.peek(false);
        }
        self.dock.hider.reassert(false);
        let mode = self.settings.dock_mode.clone();
        let own = std::process::id();
        let fg = taskbar::foreground_rect(own);
        let (cx, cy) = taskbar::cursor_pos();
        let now = Instant::now();
        let launcher_open = self.launcher.visible();
        let menu_open = self.dock.menu_open && self.menu.as_ref().is_some_and(|m| m.window().is_visible());
        if self.dock.menu_open && !menu_open {
            self.dock.menu_open = false;
        }
        let launcher_monitor = self.launcher.window().filter(|_| launcher_open).map(|w| {
            let p = w.position();
            (p.x, p.y)
        });
        let single = self.dock.wins.len() == 1;
        for w in self.dock.wins.iter_mut() {
            let mon = w.monitor;
            let fullscreen = taskbar::is_fullscreen(mon, own);
            let at_edge = !fullscreen && model::edge_reveal(cx, cy, mon);
            if fullscreen {
                w.edge_revealed = false;
                w.last_inside = None;
            }
            let s = w.scale;
            let left = w.origin.0 + (w.ui.get_capsule_x() * s) as i32;
            let top = w.origin.1 + (w.ui.get_capsule_y() * s) as i32;
            let cap = (left, top, left + (w.ui.get_capsule_w() * s) as i32, top + (w.ui.get_capsule_h() * s) as i32);
            let inside = !w.slid && cx >= cap.0 - 12 && cx <= cap.2 + 12 && cy >= cap.1 - 16 && cy <= cap.3 + 16;
            if at_edge {
                w.last_inside = Some(now);
                w.edge_revealed = true;
            } else if inside || menu_open {
                w.last_inside = Some(now);
            }
            let recent = w.last_inside.is_some_and(|t| now - t <= HOVER_GRACE);
            let hover_reveal = if mode == "oculta" {
                at_edge || inside || recent
            } else {
                if w.edge_revealed && !(at_edge || inside || recent) {
                    w.edge_revealed = false;
                }
                w.edge_revealed
            };
            let local_fg = fg.filter(|(_, m)| *m == mon).map(|(r, _)| r);
            let launcher_here = launcher_open
                && (single || launcher_monitor.is_some_and(|(x, y)| x >= mon.0 && x < mon.2 && y >= mon.1 && y < mon.3));
            let hide = model::should_dodge(cap, local_fg, &mode, DodgeState { menu_open: menu_open || launcher_here, hover_reveal, fullscreen });
            if hide != w.slid {
                w.slid = hide;
                w.ui.set_slid(hide);
            }
        }
    }

    /// Sair do Ventude: barra do Windows de volta.
    pub fn shutdown_dock(&mut self) {
        self.restore_dock();
    }
}
