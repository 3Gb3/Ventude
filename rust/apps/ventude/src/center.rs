//! Tela de Notificações (avisos do Ventude + notificações dos outros apps) e a página "Em segundo
//! plano" (apps da bandeja) do Lançador. O sino da Doca e o do Lançador mostram o selo de não lidas.

use std::collections::HashSet;
use std::sync::mpsc::Sender;

use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use ventude_core::notices::{self, Notices};
use ventude_win::tray::{self, TrayApp};
use ventude_win::winnotify::{self, Command, Snapshot};

use super::{App, MenuCtx, on_ui, test_action, test_dir};
use crate::command::Action;
use crate::{MenuItem, NoticeItem, Tile};

#[derive(Default)]
pub struct CenterState {
    pub notices: Notices,
    windows: Snapshot,
    /// Notificações do Windows já vistas (o selo só conta as novas).
    seen: HashSet<u32>,
    worker: Option<Sender<Command>>,
    pub background: Vec<TrayApp>,
    background_icons: Vec<Option<Image>>,
    /// Logo de cada app (AUMID) das notificações do Windows.
    logos: std::collections::HashMap<String, Image>,
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn png_image(bytes: &[u8]) -> Option<Image> {
    if bytes.is_empty() {
        return None;
    }
    let img = image::load_from_memory(bytes).ok()?.thumbnail(64, 64).to_rgba8();
    let (w, h) = img.dimensions();
    Some(Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h)))
}

/// Aba da ilha que combina com o aviso (clicar nele leva até lá).
fn tab_for(kind: &str) -> Option<&'static str> {
    match kind {
        "limits" => Some("limits"),
        "agenda" => Some("agenda"),
        "hardware" => Some("hardware"),
        _ => None,
    }
}

impl App {
    pub fn load_notices(&mut self) {
        let text = self.store.as_ref().and_then(|s| s.meta(notices::META_KEY).ok().flatten()).unwrap_or_default();
        self.center.notices = Notices::from_json(&text);
    }

    fn save_notices(&self) {
        if let Some(store) = self.store.as_ref() {
            let _ = store.set_meta(notices::META_KEY, &self.center.notices.to_json());
        }
    }

    /// Guarda um aviso na central (música, volume e confirmações rápidas não entram).
    pub fn record_notice(&mut self, title: &str, text: &str, kind: &str, icon: &str) {
        if self.center.notices.add(title, text, kind, icon, "", now()).is_some() {
            self.save_notices();
            self.notices_changed();
        }
    }

    /// Liga ou desliga a leitura das notificações dos outros apps (Ajustes).
    pub fn sync_windows_notices(&mut self) {
        let wanted = self.settings.windows_notifications && test_dir().is_none();
        if wanted && self.center.worker.is_none() {
            self.center.worker = Some(winnotify::spawn(Box::new(|snap| on_ui(move |app| app.on_windows_notices(snap)))));
        } else if !wanted && let Some(tx) = self.center.worker.take() {
            let _ = tx.send(Command::Stop);
            self.center.windows = Snapshot::default();
            self.notices_changed();
        }
    }

    fn on_windows_notices(&mut self, mut snap: Snapshot) {
        for (aumid, bytes) in std::mem::take(&mut snap.logos) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let rgba = img.to_rgba8();
                let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height());
                self.center.logos.insert(aumid, Image::from_rgba8(buffer));
            }
        }
        self.center.windows = snap;
        if self.launcher.visible() && self.launcher.page() == "notifications" {
            self.mark_notices_read();
        }
        self.notices_changed();
    }

    pub fn unread_total(&self) -> usize {
        let windows = self.center.windows.items.iter().filter(|n| !self.center.seen.contains(&n.id)).count();
        self.center.notices.unread() + windows
    }

    fn mark_notices_read(&mut self) {
        if self.center.notices.mark_all_read() {
            self.save_notices();
        }
        self.center.seen.extend(self.center.windows.items.iter().map(|n| n.id));
    }

    /// Selos (Doca e Lançador) e a tela, se aberta.
    pub fn notices_changed(&mut self) {
        let unread = self.unread_total();
        for w in self.dock_uis() {
            w.set_unread(unread > 0);
        }
        if let Some(ui) = self.launcher.ui() {
            ui.set_unread(unread as i32);
        }
        if self.launcher.visible() && self.launcher.page() == "notifications" {
            self.render_notices();
        }
    }

    /// Abriu a tela de Notificações: lê mais rápido, marca tudo como visto e desenha.
    pub fn open_notices_page(&mut self) {
        if let Some(tx) = self.center.worker.as_ref() {
            let _ = tx.send(Command::Fast(true));
            let _ = tx.send(Command::Refresh);
        }
        self.mark_notices_read();
        self.render_notices();
        self.notices_changed();
    }

    pub fn left_notices_page(&self) {
        if let Some(tx) = self.center.worker.as_ref() {
            let _ = tx.send(Command::Fast(false));
        }
    }

    fn render_notices(&mut self) {
        let Some(ui) = self.launcher.ui().map(|u| u.clone_strong()) else { return };
        let now = now();
        let mut rows = Vec::new();
        let row = |key: String, header: bool, title: &str, text: &str, when: String, icon: &str| NoticeItem {
            key: key.into(),
            header,
            title: title.into(),
            text: text.into(),
            when: when.into(),
            icon: icon.into(),
            image: Image::default(),
            has_image: false,
            unread: false,
        };
        // Grupos: os do Ventude por tipo, os do Windows por app; o grupo com o mais novo vem antes.
        let mut groups: Vec<(f64, Vec<NoticeItem>)> = Vec::new();
        let mut own: Vec<(&str, Vec<&notices::Notice>)> = Vec::new();
        for n in self.center.notices.newest_first() {
            let label = notices::group_of(&n.kind).0;
            match own.iter_mut().find(|(l, _)| *l == label) {
                Some((_, list)) => list.push(n),
                None => own.push((label, vec![n])),
            }
        }
        for (label, list) in own {
            let newest = list.first().map_or(0.0, |n| n.at);
            let mut items = vec![row(format!("g:{}", list[0].kind), true, label, "", String::new(), "")];
            items.extend(list.iter().map(|n| NoticeItem {
                unread: !n.read,
                ..row(format!("v:{}", n.id), false, &n.title, &n.text, notices::when_text(n.at, now), &n.icon)
            }));
            groups.push((newest, items));
        }
        let mut apps: Vec<(&str, Vec<&winnotify::WinNotice>)> = Vec::new();
        for n in &self.center.windows.items {
            match apps.iter_mut().find(|(a, _)| *a == n.app) {
                Some((_, list)) => list.push(n),
                None => apps.push((&n.app, vec![n])),
            }
        }
        for (app, list) in apps {
            let newest = list.iter().map(|n| n.at).fold(0.0, f64::max);
            let mut items = vec![row(format!("ga:{app}"), true, app, "", String::new(), "")];
            items.extend(list.iter().map(|n| {
                let logo = self.center.logos.get(&n.aumid).cloned();
                NoticeItem {
                    has_image: logo.is_some(),
                    image: logo.unwrap_or_default(),
                    ..row(format!("w:{}", n.id), false, &n.title, &n.text, notices::when_text(n.at, now), "bell")
                }
            }));
            groups.push((newest, items));
        }
        groups.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, items) in groups {
            rows.extend(items);
        }
        let note = if !self.settings.windows_notifications {
            ""
        } else {
            match self.center.windows.access.as_str() {
                "denied" => "O Windows não deixou ler as notificações dos outros apps. Clique para abrir Configurações > Privacidade > Notificações.",
                "unspecified" => "Clique para deixar o Ventude mostrar aqui as notificações dos outros apps (Discord, WhatsApp, e-mail…).",
                _ => "",
            }
        };
        ui.set_notices(ModelRc::new(VecModel::from(rows)));
        ui.set_notices_note(note.into());
        ui.set_quiet(self.settings.quiet_mode);
    }

    /// Clique, fechar ou limpar na tela de Notificações.
    pub fn notice_action(&mut self, key: &str, action: &str) {
        let (prefix, rest) = key.split_once(':').unwrap_or(("", key));
        let send = |app: &App, cmd: Command| {
            if test_dir().is_some() {
                test_action("notificações do windows: remover");
            } else if let Some(tx) = app.center.worker.as_ref() {
                let _ = tx.send(cmd);
            }
        };
        match (action, prefix) {
            ("clear", _) => {
                self.center.notices.clear();
                for n in std::mem::take(&mut self.center.windows.items) {
                    send(self, Command::Remove(n.id));
                }
                self.save_notices();
            }
            ("permission", _) => {
                let _ = self.run_action(Action::Open { kind: "system".into(), target: "ms-settings:privacy-notifications".into(), label: "Notificações".into() });
            }
            ("dismiss", "v") => {
                if let Ok(id) = rest.parse() {
                    self.center.notices.dismiss(id);
                    self.save_notices();
                }
            }
            ("dismiss", "g") => {
                self.center.notices.dismiss_group(rest);
                self.save_notices();
            }
            ("dismiss", "w") => {
                if let Ok(id) = rest.parse::<u32>() {
                    self.center.windows.items.retain(|n| n.id != id);
                    send(self, Command::Remove(id));
                }
            }
            ("dismiss", "ga") => {
                let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.center.windows.items).into_iter().partition(|n| n.app == rest);
                self.center.windows.items = keep;
                for n in gone {
                    send(self, Command::Remove(n.id));
                }
            }
            ("open", "v") => {
                let kind = rest.parse::<i64>().ok().and_then(|id| self.center.notices.items.iter().find(|n| n.id == id)).map(|n| n.kind.clone());
                if let Some(tab) = kind.as_deref().and_then(tab_for) {
                    self.dismiss_launcher();
                    let _ = self.run_action(Action::Tab(tab.into()));
                }
            }
            ("open", "w") => {
                let notice = rest.parse::<u32>().ok().and_then(|id| self.center.windows.items.iter().find(|n| n.id == id)).cloned();
                if let Some(n) = notice
                    && !n.aumid.is_empty()
                {
                    self.dismiss_launcher();
                    let _ = self.run_action(Action::Open { kind: "uwp".into(), target: format!(r"shell:AppsFolder\{}", n.aumid), label: n.app });
                }
            }
            _ => {}
        }
        self.notices_changed();
        self.render_notices();
    }

    pub fn toggle_quiet(&mut self) {
        self.settings.quiet_mode = !self.settings.quiet_mode;
        if let Some(store) = self.store.as_ref() {
            let _ = store.set_setting("quiet_mode", &serde_json::json!(self.settings.quiet_mode));
        }
        self.refresh_controls();
        self.render_notices();
    }

    // ---------- Em segundo plano ----------

    /// Lê os apps da bandeja numa thread (registro + processos) e desenha.
    pub fn load_background(&mut self) {
        std::thread::spawn(|| {
            let apps: Vec<TrayApp> = tray::tray_apps().into_iter().filter(|a| !tray::is_ventude(a)).collect();
            on_ui(move |app| app.show_background(apps));
        });
    }

    fn show_background(&mut self, apps: Vec<TrayApp>) {
        self.center.background_icons = apps.iter().map(|a| png_image(&a.icon)).collect();
        self.center.background = apps;
        self.render_background();
    }

    pub fn render_background(&mut self) {
        let mut tiles = Vec::new();
        for (i, a) in self.center.background.clone().iter().enumerate() {
            let image = match self.center.background_icons.get(i).cloned().flatten() {
                Some(img) => Some(img),
                None => self.launcher.image("app", &a.exe).1,
            };
            tiles.push(Tile {
                key: format!("bg:{i}").into(),
                title: a.name.as_str().into(),
                icon: "app".into(),
                has_image: image.is_some(),
                image: image.unwrap_or_default(),
            });
        }
        if let Some(ui) = self.launcher.ui() {
            ui.set_tray_apps(ModelRc::new(VecModel::from(tiles)));
        }
    }

    fn background_app(&self, key: &str) -> Option<TrayApp> {
        let i: usize = key.strip_prefix("bg:")?.parse().ok()?;
        self.center.background.get(i).cloned()
    }

    pub fn background_open(&mut self, key: &str) {
        let Some(a) = self.background_app(key) else { return };
        self.dismiss_launcher();
        let msg = self.run_action(Action::Open { kind: "app".into(), target: a.exe, label: a.name });
        self.launcher_status(&msg);
    }

    pub fn background_menu(&mut self, key: &str) {
        let Some(a) = self.background_app(key) else { return };
        let item = |key: &str, label: &str, icon: &str, danger: bool| MenuItem { key: key.into(), label: label.into(), icon: icon.into(), danger, separator: false };
        let items = vec![
            item("open", "Abrir", "external", false),
            item("reveal", "Abrir local do arquivo", "folder-open", false),
            MenuItem { separator: true, ..Default::default() },
            item("bg-close", "Fechar", "close", false),
            item("bg-kill", "Encerrar (forçar)", "power", true),
        ];
        self.menu_ctx = MenuCtx::Launcher { kind: "app".into(), target: a.exe, label: a.name.clone() };
        let (x, y) = ventude_win::taskbar::cursor_pos();
        self.show_popup(items, &a.name, x, y, false);
    }

    /// Fechar (pede para a janela fechar) ou Encerrar (termina o processo).
    pub fn background_close(&mut self, exe: &str, name: &str, force: bool) -> String {
        let msg = if test_dir().is_some() {
            test_action(&format!("segundo plano {} {exe}", if force { "encerrar" } else { "fechar" }));
            format!("(teste) {name}")
        } else {
            tray::close_app(name, exe, force)
        };
        // Relê depois de o app ter tempo de sair.
        super::launcher::later(std::time::Duration::from_millis(1200), |app| {
            if app.launcher.page() == "background" {
                app.load_background();
            }
        });
        msg
    }
}
