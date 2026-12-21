//! Doca: prévias ao vivo das janelas (DWM) ao parar o mouse num app, arrastar para reordenar e o
//! ícone que voa do Lançador até a Doca ao fixar.

use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Model, VecModel};
use ventude_win::dwm;
use ventude_win::taskbar;

use super::super::launcher::later;
use super::super::{App, test_dir, with_app};
use crate::{DockPreview, FlyIcon, PreviewCard};

const SHOW_AFTER: Duration = Duration::from_millis(450);
const HIDE_AFTER: Duration = Duration::from_millis(280);
const MAX_CARDS: usize = 6;
// Medidas do preview.slint (px lógicos).
const CARD_W: f32 = 248.0;
const CARD_H: f32 = 180.0;
const PAD: f32 = 8.0;
const THUMB: (f32, f32, f32, f32) = (8.0, 32.0, 232.0, 138.0);
const FLY_FOR: Duration = Duration::from_millis(380);

#[derive(Default)]
pub struct PreviewState {
    ui: Option<DockPreview>,
    model: Option<std::rc::Rc<VecModel<PreviewCard>>>,
    /// Doca (monitor) e app das prévias abertas.
    dock: usize,
    key: String,
    hwnds: Vec<isize>,
    handles: Vec<isize>,
    pending: String,
    inside: bool,
    show_timer: Option<slint::Timer>,
    hide_timer: Option<slint::Timer>,
    fly: Option<(FlyIcon, slint::Timer)>,
}

impl PreviewState {
    pub fn visible(&self) -> bool {
        self.ui.as_ref().is_some_and(|u| u.window().is_visible())
    }

    pub fn window(&self) -> Option<&slint::Window> {
        self.ui.as_ref().filter(|u| u.window().is_visible()).map(|u| u.window())
    }
}

impl App {
    /// O mouse entrou num botão da Doca (ou saiu: `key` vazio).
    pub fn dock_hovered(&mut self, index: usize, key: &str) {
        let p = &mut self.previews;
        p.pending = key.to_string();
        if key.is_empty() {
            p.show_timer = None;
            self.schedule_preview_hide();
            return;
        }
        p.hide_timer = None;
        let has_windows = self.dock.wins.get(index).and_then(|w| w.items.iter().find(|i| i.key == key)).is_some_and(|i| !i.windows.is_empty());
        if !has_windows || self.dock.menu_open {
            self.hide_preview();
            return;
        }
        if self.previews.visible() {
            if self.previews.key != key {
                self.show_preview(index, key);
            }
            return;
        }
        let key = key.to_string();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, SHOW_AFTER, move || {
            let key = key.clone();
            with_app(move |app| {
                if app.previews.pending == key {
                    app.show_preview(index, &key);
                }
            })
        });
        self.previews.show_timer = Some(timer);
    }

    fn schedule_preview_hide(&mut self) {
        if !self.previews.visible() {
            return;
        }
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, HIDE_AFTER, || {
            with_app(|app| {
                if !app.previews.inside && app.previews.pending.is_empty() {
                    app.hide_preview();
                }
            })
        });
        self.previews.hide_timer = Some(timer);
    }

    fn ensure_preview_ui(&mut self) -> Option<DockPreview> {
        if self.previews.ui.is_none() {
            let ui = DockPreview::new().ok()?;
            let model = std::rc::Rc::new(VecModel::default());
            ui.set_cards(model.clone().into());
            ui.on_open(|i| with_app(move |app| app.preview_open(i as usize)));
            ui.on_close_window(|i| with_app(move |app| app.preview_close(i as usize)));
            ui.on_hovering(|inside| {
                with_app(move |app| {
                    app.previews.inside = inside;
                    if inside {
                        app.previews.hide_timer = None;
                    } else {
                        app.schedule_preview_hide();
                    }
                })
            });
            self.previews.ui = Some(ui);
            self.previews.model = Some(model);
        }
        self.previews.ui.as_ref().map(|u| u.clone_strong())
    }

    fn show_preview(&mut self, index: usize, key: &str) {
        let Some(item) = self.dock.wins.get(index).and_then(|w| w.items.iter().find(|i| i.key == key)).cloned() else { return };
        let windows: Vec<_> = item.windows.iter().take(MAX_CARDS).cloned().collect();
        if windows.is_empty() {
            self.hide_preview();
            return;
        }
        let Some(ui) = self.ensure_preview_ui() else { return };
        self.unregister_thumbnails();
        let (_, launcher_image) = self.launcher.image(&item.kind, &super::icon_path(&item));
        let cards: Vec<PreviewCard> = windows
            .iter()
            .map(|w| {
                let icon = launcher_image.clone().or_else(|| self.hwnd_icon(w.hwnd));
                PreviewCard { title: w.title.as_str().into(), has_icon: icon.is_some(), icon: icon.unwrap_or_default(), active: w.foreground }
            })
            .collect();
        if let Some(model) = self.previews.model.as_ref() {
            model.set_vec(cards);
        }
        let Some(dock) = self.dock.wins.get(index) else { return };
        let slot = dock.items.iter().position(|i| i.key == key).unwrap_or(0);
        let center = dock.ui.invoke_slot_center(slot as i32);
        let scale = dock.scale;
        let width = PAD + windows.len() as f32 * (CARD_W + PAD);
        let height = CARD_H + PAD * 2.0;
        let mut x = dock.origin.0 + ((center - width / 2.0) * scale) as i32;
        let y = dock.origin.1 + ((48.0 - 12.0 - height) * scale) as i32;
        if test_dir().is_none() {
            let (left, _, right, _) = dock.monitor;
            x = x.clamp(left + 8, (right - (width * scale) as i32 - 8).max(left + 8));
        }
        ventude_surface::place(ui.window(), x, y, width, height);
        if !ui.window().is_visible() {
            ventude_surface::set_opaque(ui.window(), true);
            let _ = ui.show();
            dwm::ink_frame(ventude_surface::hwnd_of(ui.window()), 0x2A2E36);
        }
        ventude_surface::raise(ui.window());
        self.previews.dock = index;
        self.previews.key = key.to_string();
        self.previews.hwnds = windows.iter().map(|w| w.hwnd).collect();
        let destination = ventude_surface::hwnd_of(ui.window());
        for (i, w) in windows.iter().enumerate() {
            let handle = dwm::register_thumbnail(destination, w.hwnd);
            if handle != 0 {
                let left = (PAD + i as f32 * (CARD_W + PAD) + THUMB.0) * scale;
                let top = (PAD + THUMB.1) * scale;
                let (bw, bh) = ((THUMB.2 * scale) as i32, (THUMB.3 * scale) as i32);
                let (tw, th) = dwm::fit(dwm::thumbnail_size(handle), (bw, bh));
                let l = left as i32 + (bw - tw) / 2;
                let t = top as i32 + (bh - th) / 2;
                dwm::place_thumbnail(handle, (l, t, l + tw, t + th), 255);
            }
            self.previews.handles.push(handle);
        }
        let live = self.previews.handles.iter().filter(|h| **h != 0).count();
        log::info!("prévias da doca: {live} de {} ao vivo", self.previews.handles.len());
    }

    fn unregister_thumbnails(&mut self) {
        for handle in self.previews.handles.drain(..) {
            dwm::unregister_thumbnail(handle);
        }
    }

    pub fn hide_preview(&mut self) {
        self.previews.show_timer = None;
        self.previews.hide_timer = None;
        self.unregister_thumbnails();
        if let Some(ui) = self.previews.ui.as_ref() {
            let _ = ui.hide();
        }
        self.previews.key.clear();
        self.previews.inside = false;
    }

    fn preview_open(&mut self, i: usize) {
        let Some(&hwnd) = self.previews.hwnds.get(i) else { return };
        self.hide_preview();
        self.window_action(&format!("ativar {hwnd}"), || {
            taskbar::activate(hwnd);
        });
        later(Duration::from_millis(150), |app| app.dock.poke());
    }

    fn preview_close(&mut self, i: usize) {
        let Some(&hwnd) = self.previews.hwnds.get(i) else { return };
        self.window_action(&format!("fechar {hwnd}"), || taskbar::close(hwnd));
        let (index, key) = (self.previews.dock, self.previews.key.clone());
        // A lista de janelas chega de novo em seguida: refaz as prévias sem a que fechou.
        later(Duration::from_millis(500), move |app| {
            if app.previews.visible() && app.previews.key == key {
                app.show_preview(index, &key);
            }
        });
        later(Duration::from_millis(100), |app| app.dock.poke());
    }

    // ------------------------------------------------------------------ reordenar

    /// Soltou o botão `key` arrastado até a posição `target` (fixados entre si; abertos entre si).
    pub fn dock_reorder(&mut self, index: usize, key: &str, target: i32) {
        self.hide_preview();
        let Some(w) = self.dock.wins.get(index) else { return };
        let items = w.items.clone();
        let Some(from) = items.iter().position(|i| i.key == key) else { return };
        let pinned = items.iter().filter(|i| i.pinned()).count();
        let item = &items[from];
        if item.pinned() {
            let to = (target.max(0) as usize).min(pinned.saturating_sub(1));
            if to == from {
                return;
            }
            let mut ids: Vec<i64> = items.iter().filter(|i| i.pinned()).map(|i| i.pin_id).collect();
            let id = ids.remove(from);
            ids.insert(to, id);
            if let Some(dir) = test_dir() {
                let _ = std::fs::write(dir.join("acao.txt"), format!("doca reordenar {key} {from}->{to}"));
            }
            if let Some(store) = self.store.as_ref() {
                let _ = store.reorder_pins(&ids);
            }
        } else {
            let unpinned: Vec<String> = items.iter().filter(|i| !i.pinned()).map(|i| i.key.clone()).collect();
            let local_from = from - pinned;
            let local_to = (target.max(pinned as i32) as usize - pinned).min(unpinned.len().saturating_sub(1));
            if local_to == local_from {
                return;
            }
            let mut order = unpinned;
            let moved = order.remove(local_from);
            order.insert(local_to, moved);
            if let Some(dir) = test_dir() {
                let _ = std::fs::write(dir.join("acao.txt"), format!("doca reordenar {key} {from}->{}", local_to + pinned));
            }
            // Os abertos na nova ordem, na frente dos que lembramos mas não estão abertos agora.
            let rest: Vec<String> = self.dock.order.iter().filter(|k| !order.contains(k)).cloned().collect();
            self.dock.order = order.into_iter().chain(rest).collect();
            if let (Some(store), Ok(json)) = (self.store.as_ref(), serde_json::to_string(&self.dock.order)) {
                let _ = store.set_meta(super::ORDER_KEY, &json);
            }
        }
        self.dock_pins_changed();
    }

    // ------------------------------------------------------------------ ícone voando

    /// Faz o ícone voar do ponto `from` (tela, px físicos) até o botão `key` da Doca principal.
    pub fn fly_to_dock(&mut self, key: &str, image: Image, from: (i32, i32)) {
        if !self.dock.active() || self.settings.animation == "off" {
            return;
        }
        let Some(w) = self.dock.wins.first() else { return };
        let Some(slot) = w.items.iter().position(|i| i.key.eq_ignore_ascii_case(key) || i.target.eq_ignore_ascii_case(key)) else { return };
        let scale = w.scale;
        let center = w.ui.invoke_slot_center(slot as i32);
        let to = (w.origin.0 + (center * scale) as i32, w.origin.1 + ((48.0 + 21.0) * scale) as i32);
        let slot_key = w.items[slot].key.clone();
        let Ok(ui) = FlyIcon::new() else { return };
        ui.set_symbol(image);
        let half = (24.0 * scale) as i32;
        let start = Instant::now();
        let control = ((from.0 + to.0) / 2, from.1.min(to.1) - (140.0 * scale) as i32);
        let off = test_dir().is_some();
        let place = move |ui: &FlyIcon, t: f32| {
            let u = 1.0 - t;
            let x = u * u * from.0 as f32 + 2.0 * u * t * control.0 as f32 + t * t * to.0 as f32;
            let y = u * u * from.1 as f32 + 2.0 * u * t * control.1 as f32 + t * t * to.1 as f32;
            let (x, y) = if off { (-32000, y as i32) } else { (x as i32 - half, y as i32 - half) };
            ventude_surface::place(ui.window(), x, y, 48.0, 48.0);
            ui.set_progress(t);
        };
        place(&ui, 0.0);
        let _ = ui.show();
        let timer = slint::Timer::default();
        let weak = ui.as_weak();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(15), move || {
            let Some(ui) = weak.upgrade() else { return };
            let t = (start.elapsed().as_secs_f32() / FLY_FOR.as_secs_f32()).min(1.0);
            // ease-in-out
            let e = if t < 0.5 { 2.0 * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(2) / 2.0 };
            place(&ui, e);
            if t >= 1.0 {
                let key = slot_key.clone();
                with_app(move |app| app.fly_landed(&key));
            }
        });
        self.previews.fly = Some((ui, timer));
    }

    fn fly_landed(&mut self, key: &str) {
        if let Some((ui, _)) = self.previews.fly.take() {
            let _ = ui.hide();
        }
        if let Some(w) = self.dock.wins.first() {
            w.ui.set_bouncing(key.into());
            later(Duration::from_millis(420), |app| {
                if let Some(w) = app.dock.wins.first() {
                    w.ui.set_bouncing(Default::default());
                }
            });
        }
    }

    /// Fotos de teste das prévias.
    pub fn previews_window(&self) -> Option<&slint::Window> {
        self.previews.window()
    }

    /// Para os testes: quantos cartões estão abertos.
    #[allow(dead_code)]
    pub fn preview_count(&self) -> usize {
        self.previews.model.as_ref().map(|m| m.row_count()).unwrap_or(0)
    }
}
