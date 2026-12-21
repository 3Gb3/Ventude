//! Abas Atalhos e Estante da ilha, soltar coisas na ilha (arquivos, links, textos) e o histórico do
//! que você copia (Ctrl + C), como na versão em Python.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use slint::{Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use ventude_core::shelf::{Shelf, ShelfItem, shelf_dir};
use ventude_core::store::now_ts;
use ventude_win::dragdrop::{self, AnyDropCallbacks, Dropped};
use ventude_win::shell::{Shell, ShellEvent};

use super::{App, MenuCtx, on_ui, test_action, test_dir, with_app};
use crate::{GridTile, MenuItem};

const TAG_APP: u32 = 1;
const TAG_FOLDER: u32 = 2;

pub struct PagesState {
    pub shelf: Shelf,
    filter: String,
    clip_seq: u32,
    shell: Option<Shell>,
    zones: Vec<String>,
    shortcuts_model: Rc<VecModel<GridTile>>,
    shelf_model: Rc<VecModel<GridTile>>,
    /// Chave do ícone de cada bloco (para trocar quando o ícone chegar).
    shortcut_icons: Vec<String>,
    shortcut_ids: Vec<i64>,
    shelf_icons: Vec<String>,
    shelf_ids: Vec<i64>,
    clip_timer: Option<slint::Timer>,
    drop_registered: bool,
    qr_text: String,
}

impl Default for PagesState {
    fn default() -> Self {
        Self {
            shelf: Shelf::default(),
            filter: "all".into(),
            clip_seq: 0,
            shell: None,
            zones: Vec::new(),
            shortcuts_model: Rc::new(VecModel::default()),
            shelf_model: Rc::new(VecModel::default()),
            shortcut_icons: Vec::new(),
            shortcut_ids: Vec::new(),
            shelf_icons: Vec::new(),
            shelf_ids: Vec::new(),
            clip_timer: None,
            drop_registered: false,
            qr_text: String::new(),
        }
    }
}

/// app | folder | file, como `launcher.kind_for` do Python.
pub fn kind_for(path: &str) -> &'static str {
    let p = Path::new(path);
    if p.is_dir() {
        return "folder";
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if matches!(ext.as_str(), "exe" | "lnk" | "url" | "bat" | "cmd" | "appref-ms" | "msc") { "app" } else { "file" }
}

/// "github.com" -> "https://github.com"; vazio ou com espaço -> None.
pub fn normalize_url(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) || !t.contains('.') && !t.starts_with("http") {
        return None;
    }
    Some(if t.starts_with("http://") || t.starts_with("https://") { t.to_string() } else { format!("https://{t}") })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn parse_color(hex: &str) -> Option<Color> {
    let h = hex.trim_start_matches('#');
    let full: String = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.chars().take(6).collect() };
    let v = u32::from_str_radix(&full, 16).ok()?;
    Some(Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

fn menu_item(key: &str, label: &str, icon: &str, danger: bool) -> MenuItem {
    MenuItem { key: key.into(), label: label.into(), icon: icon.into(), danger, separator: false }
}

fn separator() -> MenuItem {
    MenuItem { separator: true, ..Default::default() }
}

impl App {
    /// Na abertura: estante (fixados), alvo de soltar, histórico de cópias e o "Abrir" do Windows.
    pub fn init_pages(&mut self) {
        self.pages.shelf = Shelf::load(self.store.as_ref());
        self.pages.clip_seq = ventude_win::clipboard::sequence();
        if let Some(ui) = self.ui() {
            ui.set_shortcuts(ModelRc::from(self.pages.shortcuts_model.clone()));
            ui.set_shelf(ModelRc::from(self.pages.shelf_model.clone()));
            ui.on_shortcut_add(|kind| with_app(move |app| app.shortcut_add(&kind)));
            ui.on_site_add(|url, name| with_app(move |app| app.site_add(&url, &name)));
            ui.on_want_keyboard(|| with_app(App::island_keyboard));
            ui.on_shelf_set_filter(|f| with_app(move |app| app.shelf_filter(&f)));
            ui.on_shelf_paste(|| with_app(App::shelf_paste));
            ui.on_shelf_clear(|| with_app(App::shelf_clear));
            ui.on_tile_clicked(|page, key| with_app(move |app| app.tile_clicked(&page, &key)));
            ui.on_tile_menu(|page, key| with_app(move |app| app.tile_menu(&page, &key)));
            ui.on_tile_drag(|page, key| with_app(move |app| app.tile_drag(&page, &key)));
            ui.on_renamed(|key, text| with_app(move |app| app.shortcut_renamed(&key, &text)));
            ui.on_qr_copy(|| {
                with_app(|app| {
                    let text = app.pages.qr_text.clone();
                    if ventude_win::clipboard::set_text(&text) {
                        app.pages.clip_seq = ventude_win::clipboard::sequence();
                        app.show_toast("copy", "Texto do QR copiado");
                    }
                })
            });
        }
        self.pages.shell = Some(Shell::spawn(|event| on_ui(move |app| app.shell_event(event))));
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(700), || with_app(App::clipboard_tick));
        self.pages.clip_timer = Some(timer);
        self.render_shortcuts();
        self.render_shelf();
        self.register_drop(0);
    }

    /// O HWND da ilha só existe depois de ela aparecer: tenta por ~2 s.
    fn register_drop(&mut self, tries: u32) {
        if self.pages.drop_registered {
            return;
        }
        let hwnd = self.ui().map(|ui| ventude_surface::hwnd_of(ui.window())).unwrap_or(0);
        if hwnd == 0 {
            if tries < 40 {
                super::launcher::later(Duration::from_millis(50), move |app| app.register_drop(tries + 1));
            }
            return;
        }
        let result = dragdrop::register_any(
            hwnd,
            AnyDropCallbacks {
                over: Box::new(|content, x, y| {
                    let content = content.clone();
                    super::with_app_ret(move |app| app.drop_over(&content, x, y)).unwrap_or(false)
                }),
                leave: Box::new(|| with_app(App::drop_leave)),
                dropped: Box::new(|content, x, y| with_app(move |app| app.drop_done(content, x, y))),
            },
        );
        match result {
            Ok(()) => self.pages.drop_registered = true,
            Err(e) => log::warn!("Soltar na ilha: {e}"),
        }
    }

    /// Para digitar na ilha (endereço do site, novo nome): pega o teclado e não fecha ao sair o mouse.
    pub fn island_keyboard(&mut self) {
        if let Some(ui) = self.ui() {
            ui.set_pinned(true);
            ventude_surface::set_activatable(ui.window(), true);
            super::activate(ui.window());
        }
    }

    // ---------- soltar na ilha ----------

    fn zones_for(&self, content: &Dropped) -> Vec<String> {
        let mut zones = Vec::new();
        if self.settings.module_enabled("shelf") {
            zones.push("shelf".to_string());
        }
        let has_paths = !content.files.is_empty() || content.text.as_deref().is_some_and(|t| normalize_url(t).is_some() && t.trim().starts_with("http"));
        if has_paths {
            if self.settings.replace_start_menu {
                zones.push("launcher".into());
            } else if self.settings.module_enabled("shortcuts") {
                zones.push("shortcuts".into());
            }
        }
        zones
    }

    /// Zona sob o ponto (pixels de tela): colunas iguais sobre o painel aberto.
    fn zone_at(&self, x: i32, y: i32) -> Option<String> {
        let ui = self.ui()?;
        let zones = &self.pages.zones;
        if zones.is_empty() {
            return None;
        }
        let (wx, wy, scale) = ventude_surface::window_origin(ui.window())?;
        let lx = (x - wx) as f32 / scale - (ui.window().size().width as f32 / scale - 860.0) / 2.0;
        let ly = (y - wy) as f32 / scale;
        if !(0.0..=860.0).contains(&lx) || !(0.0..=640.0).contains(&ly) {
            return zones.first().cloned();
        }
        let index = ((lx / (860.0 / zones.len() as f32)) as usize).min(zones.len() - 1);
        zones.get(index).cloned()
    }

    fn drop_over(&mut self, content: &Dropped, x: i32, y: i32) -> bool {
        let zones = self.zones_for(content);
        if zones.is_empty() {
            return false;
        }
        let Some(ui) = self.ui() else { return false };
        if self.pages.zones != zones {
            self.pages.zones = zones.clone();
            ui.set_drop_zones(ModelRc::new(VecModel::from(zones.iter().map(SharedString::from).collect::<Vec<_>>())));
        }
        ui.set_dropping(true);
        if !ui.get_expanded() {
            let _ = ui.show();
            ui.invoke_drop_open(SharedString::new());
        }
        let zone = self.zone_at(x, y).unwrap_or_default();
        ui.set_drop_zone(zone.into());
        true
    }

    fn drop_leave(&mut self) {
        self.pages.zones.clear();
        if let Some(ui) = self.ui() {
            ui.set_drop_zones(ModelRc::default());
            ui.set_drop_zone(SharedString::new());
            ui.set_dropping(false);
        }
    }

    fn drop_done(&mut self, content: Dropped, x: i32, y: i32) {
        let zones = self.zones_for(&content);
        self.pages.zones = zones.clone();
        let zone = self.zone_at(x, y).filter(|z| zones.contains(z)).or_else(|| zones.first().cloned()).unwrap_or_default();
        self.drop_leave();
        let mut paths = content.files.clone();
        if paths.is_empty()
            && let Some(text) = content.text.as_deref()
            && text.trim().starts_with("http")
            && !text.trim().contains(char::is_whitespace)
        {
            paths.push(text.trim().to_string());
        }
        match zone.as_str() {
            "shelf" => {
                let now = now_ts();
                let added = if !content.files.is_empty() {
                    self.pages.shelf.add_paths(&content.files, "drop", now)
                } else {
                    content.text.as_deref().map(|t| self.pages.shelf.add_text(t, "drop", now) as usize).unwrap_or(0)
                };
                self.pages.filter = "all".into();
                self.render_shelf();
                self.show_island_tab("shelf");
                if added == 0 {
                    self.set_shelf_status("Isso já está na estante.");
                }
            }
            "launcher" => {
                let mut added = 0;
                for raw in &paths {
                    let (kind, target) = if raw.starts_with("http") { ("url".to_string(), raw.clone()) } else { (kind_for(raw).to_string(), raw.clone()) };
                    let label = super::command::default_label(&target, &kind);
                    if let Some(store) = self.store.as_ref()
                        && store.pinned("start", &target).ok().flatten().is_none()
                        && store.add_pin("start", &kind, &label, &target, false).ok().flatten().is_some()
                    {
                        added += 1;
                    }
                }
                if added > 0 {
                    self.pins_changed();
                    self.show_toast("pin", &format!("{} no Iniciar", plural(added, "item fixado", "itens fixados")));
                }
            }
            "shortcuts" => {
                self.show_island_tab("shortcuts");
                self.add_shortcut_paths(&paths);
            }
            _ => {}
        }
        // Depois de soltar, o Windows nem sempre avisa que o mouse saiu: fica aberta um instante
        // para mostrar o resultado e depois confere sozinha.
        if let Some(ui) = self.ui() {
            ui.set_dropping(true);
        }
        super::launcher::later(Duration::from_millis(1500), |app| {
            if let Some(ui) = app.ui() {
                ui.set_dropping(false);
            }
        });
    }

    /// Teste: itens de exemplo nas duas abas (no banco do sandbox).
    pub fn sample_pages(&mut self) {
        let now = now_ts();
        let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        self.pages.shelf.add_paths(std::slice::from_ref(&windows), "drop", now);
        self.pages.shelf.add_text("https://github.com/3Gb3/Ventude", "drop", now);
        self.pages.shelf.add_text("#5EE6C1", "clip", now);
        self.pages.shelf.add_text("Reunião às 15h com o time\nlevar o relatório", "clip", now);
        self.add_shortcut("folder", &windows, "Windows");
        self.add_shortcut("url", "https://github.com", "GitHub");
        self.add_shortcut("app", &format!(r"{windows}\System32\notepad.exe"), "Bloco de Notas");
        self.render_shelf();
    }

    /// Mostra uma aba da ilha (abrindo o painel se preciso).
    pub fn show_island_tab(&mut self, tab: &str) {
        if let Some(ui) = self.ui() {
            ui.invoke_drop_open(tab.into());
        }
        self.tab_changed(tab);
    }

    // ---------- Atalhos ----------

    pub fn render_shortcuts(&mut self) {
        let items = self.store.as_ref().and_then(|s| s.shortcuts().ok()).unwrap_or_default();
        let mut tiles = Vec::with_capacity(items.len());
        let mut keys = Vec::with_capacity(items.len());
        let mut ids = Vec::with_capacity(items.len());
        for s in &items {
            let missing = s.kind != "url" && s.kind != "uwp" && !s.target.starts_with("shell:") && !Path::new(&s.target).exists();
            let (key, image) = if s.kind == "url" || missing { (String::new(), None) } else { self.launcher.image(&s.kind, &s.target) };
            let glyph = match s.kind.as_str() {
                "url" => "globe",
                "folder" => "folder",
                "app" | "uwp" => "apps",
                _ => "file",
            };
            tiles.push(GridTile {
                key: s.id.to_string().into(),
                title: s.label.clone().into(),
                detail: s.target.clone().into(),
                has_icon: image.is_some(),
                icon: image.unwrap_or_default(),
                glyph: glyph.into(),
                missing,
                ..Default::default()
            });
            keys.push(key);
            ids.push(s.id);
        }
        self.pages.shortcuts_model.set_vec(tiles);
        self.pages.shortcut_icons = keys;
        self.pages.shortcut_ids = ids;
        if let Some(ui) = self.ui() {
            let n = items.len();
            ui.set_shortcuts_subtitle(
                if n > 0 {
                    format!("{} · clique para abrir, botão direito para editar, arraste para a ilha para adicionar", plural(n, "atalho", "atalhos"))
                } else {
                    "Abra o que você mais usa com um clique".into()
                }
                .into(),
            );
        }
    }

    fn set_shortcuts_status(&self, text: &str) {
        if let Some(ui) = self.ui() {
            ui.set_shortcuts_status(text.into());
        }
    }

    fn add_shortcut(&mut self, kind: &str, target: &str, name: &str) -> bool {
        let label = if name.trim().is_empty() { super::command::default_label(target, kind) } else { name.trim().to_string() };
        let added = self.store.as_ref().and_then(|s| s.add_shortcut(kind, &label, target).ok()).flatten().is_some();
        if added {
            self.render_shortcuts();
        }
        added
    }

    /// Arquivos, pastas, apps e links soltos na ilha. Devolve quantos entraram.
    pub fn add_shortcut_paths(&mut self, paths: &[String]) -> usize {
        let (mut added, mut repeated, mut ignored) = (0, 0, 0);
        for raw in paths {
            let raw = raw.trim();
            let ok = if raw.starts_with("http://") || raw.starts_with("https://") {
                self.add_shortcut("url", raw, "")
            } else if !raw.is_empty() && Path::new(raw).exists() {
                self.add_shortcut(kind_for(raw), raw, "")
            } else {
                ignored += 1;
                continue;
            };
            if ok {
                added += 1;
            } else {
                repeated += 1;
            }
        }
        let mut parts = Vec::new();
        if added > 0 {
            parts.push(format!("{} adicionado{}", plural(added, "atalho", "atalhos"), if added == 1 { "" } else { "s" }));
        }
        if repeated > 0 {
            parts.push(format!("{repeated} já existia{}", if repeated == 1 { "" } else { "m" }));
        }
        if ignored > 0 {
            parts.push(format!("{} do Windows sem caminho (ignorado)", plural(ignored, "item", "itens")));
        }
        self.set_shortcuts_status(&parts.join(" · "));
        added
    }

    fn shortcut_add(&mut self, kind: &str) {
        if test_dir().is_some() {
            test_action(&format!("atalhos escolher {kind}"));
            return;
        }
        let owner = self.ui().map(|ui| ventude_surface::hwnd_of(ui.window())).unwrap_or(0);
        if let Some(ui) = self.ui() {
            ui.set_pinned(true); // a janela do Windows na frente não pode fechar a ilha
        }
        if let Some(shell) = self.pages.shell.as_ref() {
            match kind {
                "folder" => shell.pick(owner, "Escolher pasta", true, false, TAG_FOLDER, Vec::new()),
                _ => shell.pick(owner, "Escolher aplicativo", false, true, TAG_APP, Vec::new()),
            }
        }
    }

    fn site_add(&mut self, url: &str, name: &str) {
        let Some(url) = normalize_url(url) else {
            self.set_shortcuts_status("Endereço inválido. Ex.: github.com ou https://exemplo.com");
            return;
        };
        if !self.add_shortcut("url", &url, name) {
            self.set_shortcuts_status("Esse atalho já existe.");
            return;
        }
        self.set_shortcuts_status("");
        if let Some(ui) = self.ui() {
            ui.set_site_form(false);
        }
    }

    fn shell_event(&mut self, event: ShellEvent) {
        match event {
            ShellEvent::Picked(tag, paths, _) if tag == TAG_APP || tag == TAG_FOLDER => {
                self.show_island_tab("shortcuts");
                self.add_shortcut_paths(&paths);
            }
            ShellEvent::Failed(message) => log::info!("Shell: {message}"),
            _ => {}
        }
    }

    fn shortcut_by_id(&self, id: i64) -> Option<ventude_core::store::Shortcut> {
        self.store.as_ref()?.shortcuts().ok()?.into_iter().find(|s| s.id == id)
    }

    fn shortcut_menu_action(&mut self, action: &str, id: i64) {
        let Some(s) = self.shortcut_by_id(id) else { return };
        match action {
            "open" => self.tile_clicked("shortcuts", &id.to_string()),
            "reveal" => {
                let _ = self.run_action(super::command::Action::Reveal(s.target.clone()));
            }
            "rename" => {
                if let Some(ui) = self.ui() {
                    ui.set_renaming(id.to_string().into());
                    ui.set_rename_text(s.label.clone().into());
                }
                self.island_keyboard();
            }
            "back" | "forward" => {
                if let Some(store) = self.store.as_ref() {
                    let mut ids: Vec<i64> = store.shortcuts().unwrap_or_default().iter().map(|s| s.id).collect();
                    if let Some(pos) = ids.iter().position(|&i| i == id) {
                        let to = if action == "back" { pos.saturating_sub(1) } else { (pos + 1).min(ids.len() - 1) };
                        ids.swap(pos, to);
                        let _ = store.reorder_shortcuts(&ids);
                    }
                }
                self.render_shortcuts();
            }
            "remove" => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.remove_shortcut(id);
                }
                self.render_shortcuts();
                self.set_shortcuts_status(&format!("“{}” saiu dos atalhos.", s.label));
            }
            _ => {}
        }
    }

    pub fn shortcut_renamed(&mut self, key: &str, text: &str) {
        if let (Ok(id), false) = (key.parse::<i64>(), text.trim().is_empty())
            && let Some(store) = self.store.as_ref()
        {
            let _ = store.rename_shortcut(id, text.trim());
        }
        if let Some(ui) = self.ui() {
            ui.set_renaming(SharedString::new());
        }
        self.render_shortcuts();
    }

    // ---------- Estante ----------

    fn shown_shelf(&self) -> Vec<&ShelfItem> {
        self.pages
            .shelf
            .items
            .iter()
            .filter(|i| match self.pages.filter.as_str() {
                "clip" => i.source == "clip",
                "pinned" => i.pinned,
                _ => true,
            })
            .collect()
    }

    pub fn render_shelf(&mut self) {
        let shown: Vec<ShelfItem> = self.shown_shelf().into_iter().cloned().collect();
        let mut tiles = Vec::with_capacity(shown.len());
        let mut keys = Vec::with_capacity(shown.len());
        let mut ids = Vec::with_capacity(shown.len());
        for item in &shown {
            let (key, image) = match item.kind.as_str() {
                "image" => self.launcher.thumbnail(&item.value),
                "file" | "folder" => self.launcher.image(&item.kind, &item.value),
                _ => (String::new(), None),
            };
            let swatch = (item.kind == "color").then(|| parse_color(&item.value)).flatten();
            tiles.push(GridTile {
                key: item.id.to_string().into(),
                title: item.name.clone().into(),
                detail: item.value.chars().take(400).collect::<String>().into(),
                has_icon: image.is_some(),
                icon: image.unwrap_or_default(),
                glyph: match item.kind.as_str() {
                    "link" => "globe",
                    "folder" => "folder",
                    "image" => "image",
                    "text" => "document",
                    _ => "file",
                }
                .into(),
                has_swatch: swatch.is_some(),
                swatch: swatch.unwrap_or_default(),
                pinned: item.pinned,
                badge: if item.source == "clip" { "copiado".into() } else { SharedString::new() },
                missing: item.is_path() && !Path::new(&item.value).exists(),
            });
            keys.push(key);
            ids.push(item.id);
        }
        self.pages.shelf_model.set_vec(tiles);
        self.pages.shelf_icons = keys;
        self.pages.shelf_ids = ids;
        let total = self.pages.shelf.items.len();
        let history = self.settings.clipboard_history;
        let dropped = self.pages.shelf.dropped_count();
        if let Some(ui) = self.ui() {
            ui.set_shelf_filter(self.pages.filter.clone().into());
            ui.set_shelf_empty_title(
                match self.pages.filter.as_str() {
                    "clip" => "Nada copiado ainda",
                    "pinned" => "Nada fixado",
                    _ => "Estante vazia",
                }
                .into(),
            );
            ui.set_shelf_subtitle(
                if total > 0 {
                    format!(
                        "{} · {}arraste para fora para usar · fixe o que quiser guardar",
                        plural(total, "item", "itens"),
                        if history { "o que você copia entra sozinho · " } else { "" }
                    )
                } else {
                    "Um lugar temporário para o que você está levando de uma janela para outra".into()
                }
                .into(),
            );
            ui.set_shelf_count(dropped as i32);
        }
    }

    fn set_shelf_status(&self, text: &str) {
        if let Some(ui) = self.ui() {
            ui.set_shelf_status(text.into());
        }
    }

    fn shelf_filter(&mut self, filter: &str) {
        self.pages.filter = filter.to_string();
        self.render_shelf();
    }

    /// Guarda o que está na área de transferência (texto, imagem ou arquivos).
    fn shelf_paste(&mut self) {
        let Some(clip) = ventude_win::clipboard::read() else {
            self.set_shelf_status("A área de transferência está ocupada. Tente de novo.");
            return;
        };
        let ok = self.capture_clip(clip, "drop");
        self.pages.filter = "all".into();
        self.render_shelf();
        self.set_shelf_status(if ok { "" } else { "Nada novo para guardar." });
    }

    fn shelf_clear(&mut self) {
        self.pages.shelf.clear();
        self.render_shelf();
        self.set_shelf_status("");
    }

    /// Guarda uma cópia. Imagens viram PNG na pasta temporária da estante.
    fn capture_clip(&mut self, clip: ventude_win::clipboard::Clip, source: &str) -> bool {
        if clip.private {
            return false;
        }
        let now = now_ts();
        if !clip.files.is_empty() {
            return self.pages.shelf.add_paths(&clip.files, source, now) > 0;
        }
        if let Some((w, h, rgba)) = clip.image {
            let path = shelf_dir().join(format!("imagem-{}-{}.png", chrono::Local::now().format("%H%M%S"), self.pages.shelf.items.len() + 1));
            let Some(buffer) = image::RgbaImage::from_raw(w, h, rgba) else { return false };
            if buffer.save(&path).is_err() {
                return false;
            }
            return self.pages.shelf.add_image_file(&path, source, now);
        }
        if let Some(text) = clip.text {
            return self.pages.shelf.add_text(&text, source, now);
        }
        false
    }

    /// A cada 0,7 s: algo novo copiado? (só com o histórico ligado e a Estante ativa)
    fn clipboard_tick(&mut self) {
        // No teste, nunca lê a área de transferência de verdade.
        if test_dir().is_some() {
            return;
        }
        let seq = ventude_win::clipboard::sequence();
        if seq == self.pages.clip_seq {
            return;
        }
        self.pages.clip_seq = seq;
        if !self.settings.clipboard_history || !self.settings.module_enabled("shelf") {
            return;
        }
        if let Some(clip) = ventude_win::clipboard::read()
            && self.capture_clip(clip, "clip")
        {
            self.render_shelf();
        }
    }

    fn copy_item(&mut self, item: &ShelfItem) {
        let ok = if item.is_path() { ventude_win::clipboard::set_files(std::slice::from_ref(&item.value)) } else { ventude_win::clipboard::set_text(&item.value) };
        // O que o próprio Ventude copia não volta para a estante como "copiado".
        self.pages.clip_seq = ventude_win::clipboard::sequence();
        self.set_shelf_status(if !ok {
            "Não deu para copiar."
        } else if item.kind == "color" {
            "Cor copiada."
        } else if item.kind == "text" {
            "Copiado."
        } else {
            "Copiado: cole onde quiser."
        });
    }

    fn shelf_menu_action(&mut self, action: &str, id: i64) {
        let Some(item) = self.pages.shelf.get(id).cloned() else { return };
        match action {
            "open" => self.tile_clicked("shelf", &id.to_string()),
            "copy" => self.copy_item(&item),
            "qr" => self.show_qr(&item.value),
            "reveal" => {
                let _ = self.run_action(super::command::Action::Reveal(item.value.clone()));
            }
            "pin" => {
                let on = !item.pinned;
                if self.pages.shelf.pin(id, on, self.store.as_ref()) {
                    self.set_shelf_status(if on { "Fixado: continua aqui depois de fechar o Ventude." } else { "Desafixado." });
                }
                self.render_shelf();
            }
            "remove" => {
                self.pages.shelf.remove(id, self.store.as_ref());
                self.render_shelf();
            }
            _ => {}
        }
    }

    // ---------- blocos (as duas abas) ----------

    fn tile_clicked(&mut self, page: &str, key: &str) {
        let Ok(id) = key.parse::<i64>() else { return };
        if page == "shortcuts" {
            let Some(s) = self.shortcut_by_id(id) else { return };
            let message = self.run_action(super::command::Action::Open { kind: s.kind.clone(), target: s.target.clone(), label: s.label.clone() });
            let failed = message.starts_with("Não");
            self.set_shortcuts_status(if failed { &message } else { "" });
            return;
        }
        let Some(item) = self.pages.shelf.get(id).cloned() else { return };
        match item.kind.as_str() {
            "text" | "color" => self.copy_item(&item),
            "link" => {
                let _ = self.run_action(super::command::Action::Open { kind: "url".into(), target: item.value.clone(), label: item.name.clone() });
            }
            _ => {
                let kind = if item.kind == "folder" { "folder" } else { "file" };
                let _ = self.run_action(super::command::Action::Open { kind: kind.into(), target: item.value.clone(), label: item.name.clone() });
            }
        }
    }

    fn tile_menu(&mut self, page: &str, key: &str) {
        let Ok(id) = key.parse::<i64>() else { return };
        let (items, header) = if page == "shortcuts" {
            let Some(s) = self.shortcut_by_id(id) else { return };
            let ids = &self.pages.shortcut_ids;
            let pos = ids.iter().position(|&i| i == id).unwrap_or(0);
            let mut items = vec![menu_item("open", "Abrir", "external", false), menu_item("rename", "Renomear", "rename", false)];
            if s.kind != "url" && s.kind != "uwp" {
                items.push(menu_item("reveal", "Mostrar na pasta", "folder-open", false));
            }
            if pos > 0 {
                items.push(menu_item("back", "Mover para trás", "chevron-left", false));
            }
            if pos + 1 < ids.len() {
                items.push(menu_item("forward", "Mover para frente", "chevron-right", false));
            }
            items.push(separator());
            items.push(menu_item("remove", "Remover", "trash", true));
            (items, s.label)
        } else {
            let Some(item) = self.pages.shelf.get(id).cloned() else { return };
            let mut items = vec![menu_item("open", "Abrir", "external", false), menu_item("copy", "Copiar", "copy", false)];
            if !item.is_path() {
                items.push(menu_item("qr", "Mostrar QR Code", "qr", false));
            } else {
                items.push(menu_item("reveal", "Mostrar na pasta", "folder-open", false));
            }
            items.push(menu_item("pin", if item.pinned { "Desafixar" } else { "Fixar na estante" }, "pin", false));
            items.push(separator());
            items.push(menu_item("remove", "Tirar da estante", "trash", true));
            (items, item.name)
        };
        self.menu_ctx = MenuCtx::Page { page: page.to_string(), id };
        let (x, y) = ventude_win::taskbar::cursor_pos();
        if let Some(ui) = self.ui() {
            ui.set_pinned(true); // o menu pega o foco: a ilha não fecha por isso
        }
        self.show_popup(items, &header, x, y, false);
    }

    pub fn page_menu_action(&mut self, action: &str, page: &str, id: i64) {
        if page == "shortcuts" { self.shortcut_menu_action(action, id) } else { self.shelf_menu_action(action, id) }
    }

    /// Arrastar um bloco para fora: arquivos de verdade; links, textos e cores como texto.
    fn tile_drag(&mut self, page: &str, key: &str) {
        let Ok(id) = key.parse::<i64>() else { return };
        let (paths, text) = if page == "shortcuts" {
            let Some(s) = self.shortcut_by_id(id) else { return };
            if s.kind == "url" { (Vec::new(), s.target) } else { (vec![s.target], String::new()) }
        } else {
            let Some(item) = self.pages.shelf.get(id).cloned() else { return };
            if item.is_path() { (vec![item.value], String::new()) } else { (Vec::new(), item.value) }
        };
        if test_dir().is_some() {
            test_action(&format!("arrastar {}", if paths.is_empty() { text } else { paths.join(";") }));
            return;
        }
        let Some(shell) = self.pages.shell.as_ref() else { return };
        let thread = ventude_win::shell::current_thread();
        if paths.is_empty() { shell.drag_text(text, thread) } else { shell.drag(paths, thread) }
    }

    /// QR Code do texto por cima do painel (Esc ou clique fora fecha).
    pub fn show_qr(&mut self, text: &str) {
        let text = text.trim();
        let Ok(code) = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M) else {
            self.show_toast("qr", "Texto longo demais para um QR Code");
            return;
        };
        let n = code.width();
        let quiet = 2;
        let size = (n + quiet * 2) as u32;
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
        let pixels = buffer.make_mut_slice();
        pixels.fill(Rgba8Pixel { r: 255, g: 255, b: 255, a: 255 });
        for (i, color) in code.to_colors().into_iter().enumerate() {
            if color == qrcode::Color::Dark {
                let (x, y) = (i % n + quiet, i / n + quiet);
                pixels[y * size as usize + x] = Rgba8Pixel { r: 12, g: 13, b: 16, a: 255 };
            }
        }
        self.pages.qr_text = text.to_string();
        if self.launcher.visible() {
            self.dismiss_launcher();
        }
        if let Some(ui) = self.ui() {
            ui.set_qr_image(Image::from_rgba8(buffer));
            ui.set_qr_text(text.into());
            ui.set_qr_open(true);
        }
        self.open_pinned();
    }

    /// Um ícone chegou: troca nos blocos que o esperavam.
    pub fn pages_icon(&mut self, key: &str, image: &Image) {
        for (row, k) in self.pages.shortcut_icons.iter().enumerate() {
            if k == key
                && let Some(mut tile) = self.pages.shortcuts_model.row_data(row)
            {
                tile.icon = image.clone();
                tile.has_icon = true;
                self.pages.shortcuts_model.set_row_data(row, tile);
            }
        }
        for (row, k) in self.pages.shelf_icons.iter().enumerate() {
            if k == key
                && let Some(mut tile) = self.pages.shelf_model.row_data(row)
            {
                tile.icon = image.clone();
                tile.has_icon = true;
                self.pages.shelf_model.set_row_data(row, tile);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_kinds() {
        assert_eq!(normalize_url("github.com").as_deref(), Some("https://github.com"));
        assert_eq!(normalize_url("http://a.b").as_deref(), Some("http://a.b"));
        assert_eq!(normalize_url("não é site"), None);
        assert_eq!(normalize_url(""), None);
        assert_eq!(kind_for(r"C:\x\app.EXE"), "app");
        assert_eq!(kind_for(r"C:\x\nota.txt"), "file");
        assert_eq!(parse_color("#f00"), Some(Color::from_rgb_u8(255, 0, 0)));
    }
}
