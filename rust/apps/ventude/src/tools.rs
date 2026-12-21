//! Ferramentas de tela (Lançador, busca "cor"/"ocr"): conta-gotas e captura de texto (OCR).
//! A ilha sai da frente, a tela vira uma foto por monitor e a escolha acontece por cima dela.

use std::time::Duration;

use slint::{Color, ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use ventude_win::capture::{self, Shot};

use super::{App, on_ui, test_action, test_dir, with_app};
use crate::CaptureWindow;

struct Capture {
    window: CaptureWindow,
    shot: Shot,
    scale: f32,
}

#[derive(Default)]
pub struct ToolsState {
    windows: Vec<Capture>,
    mode: &'static str,
}

impl ToolsState {
    pub fn active(&self) -> bool {
        !self.windows.is_empty()
    }

    pub fn window(&self) -> Option<&slint::Window> {
        self.windows.first().map(|c| c.window.window())
    }
}

fn sample_shot(x: i32, y: i32, width: u32, height: u32) -> Shot {
    let mut bgra = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        for col in 0..width {
            let r = (col * 255 / width.max(1)) as u8;
            let g = (row * 255 / height.max(1)) as u8;
            bgra.extend_from_slice(&[180, g, r, 255]);
        }
    }
    Shot { x, y, width, height, bgra }
}

fn shot_image(shot: &Shot) -> Image {
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&shot.rgba(), shot.width, shot.height);
    Image::from_rgba8(buffer)
}

impl App {
    /// "color" ou "ocr".
    pub fn start_tool(&mut self, mode: &'static str) {
        if self.tools.active() {
            return;
        }
        if let Some(ui) = self.ui() {
            ui.invoke_close_panel();
            let _ = ui.hide();
        }
        // Um quadro para a ilha sumir da foto.
        super::launcher::later(Duration::from_millis(120), move |app| app.open_capture(mode));
    }

    fn open_capture(&mut self, mode: &'static str) {
        let monitors = ventude_surface::monitors();
        let test = test_dir().is_some();
        for (index, m) in monitors.iter().enumerate() {
            let (x, y, w, h) = m.rect;
            // No teste, nunca fotografa a tela de verdade: usa um degradê.
            let shot = if test { Some(sample_shot(x, y, w.max(1) as u32, h.max(1) as u32)) } else { capture::grab(x, y, w.max(1) as u32, h.max(1) as u32) };
            let Some(shot) = shot else { continue };
            let Ok(window) = CaptureWindow::new() else { continue };
            window.set_mode(mode.into());
            window.set_shot(shot_image(&shot));
            window.on_hovered(move |lx, ly| with_app(move |app| app.capture_hover(index, lx, ly)));
            window.on_picked(move |lx, ly| with_app(move |app| app.capture_pick(index, lx, ly)));
            window.on_selected(move |lx, ly, lw, lh| with_app(move |app| app.capture_select(index, lx, ly, lw, lh)));
            window.on_cancel(|| with_app(|app| app.close_capture()));
            let scale = m.scale.max(0.5);
            let _ = window.show();
            let (px, py) = if test { (-32000, y) } else { (x, y) };
            ventude_surface::place(window.window(), px, py, w as f32 / scale, h as f32 / scale);
            ventude_surface::set_activatable(window.window(), true);
            if index == 0 && !test {
                super::activate(window.window());
                window.invoke_focus_keys();
            }
            self.tools.windows.push(Capture { window, shot, scale });
        }
        self.tools.mode = mode;
        if self.tools.windows.is_empty() {
            self.close_capture();
            self.show_toast("alert", "Não deu para capturar a tela");
        }
    }

    fn physical(&self, index: usize, lx: f32, ly: f32) -> Option<(i32, i32)> {
        let c = self.tools.windows.get(index)?;
        Some((c.shot.x + (lx * c.scale) as i32, c.shot.y + (ly * c.scale) as i32))
    }

    fn capture_hover(&mut self, index: usize, lx: f32, ly: f32) {
        let Some((sx, sy)) = self.physical(index, lx, ly) else { return };
        let Some(c) = self.tools.windows.get(index) else { return };
        // Lupa: 11 × 11 pixels em volta do cursor.
        const R: i32 = 5;
        let side = (R * 2 + 1) as u32;
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(side, side);
        for (i, p) in buffer.make_mut_slice().iter_mut().enumerate() {
            let (dx, dy) = (i as i32 % (R * 2 + 1) - R, i as i32 / (R * 2 + 1) - R);
            let (r, g, b) = c.shot.pixel(sx + dx, sy + dy).unwrap_or((0, 0, 0));
            *p = Rgba8Pixel { r, g, b, a: 255 };
        }
        let (r, g, b) = c.shot.pixel(sx, sy).unwrap_or((0, 0, 0));
        for (i, other) in self.tools.windows.iter().enumerate() {
            if i != index {
                other.window.set_hex("".into());
            }
        }
        c.window.set_loupe(Image::from_rgba8(buffer));
        c.window.set_hex(capture::hex(r, g, b).into());
        c.window.set_swatch(Color::from_rgb_u8(r, g, b));
    }

    fn capture_pick(&mut self, index: usize, lx: f32, ly: f32) {
        let color = self.physical(index, lx, ly).and_then(|(sx, sy)| self.tools.windows.get(index)?.shot.pixel(sx, sy));
        self.close_capture();
        let Some((r, g, b)) = color else { return };
        let hex = capture::hex(r, g, b);
        if test_dir().is_some() {
            test_action(&format!("cor {hex}"));
        } else {
            ventude_win::clipboard::set_text(&hex);
        }
        self.show_toast("droplet", &format!("Cor {hex} copiada · cole onde quiser"));
    }

    fn capture_select(&mut self, index: usize, lx: f32, ly: f32, lw: f32, lh: f32) {
        let crop = self.tools.windows.get(index).and_then(|c| {
            let (sx, sy) = (c.shot.x + (lx * c.scale) as i32, c.shot.y + (ly * c.scale) as i32);
            c.shot.crop(sx, sy, (lw * c.scale) as u32, (lh * c.scale) as u32)
        });
        self.close_capture();
        let Some(crop) = crop else { return };
        self.toast_for("scan", "Lendo o texto…", Duration::from_secs(8));
        std::thread::spawn(move || {
            let result = ventude_win::ocr::recognize(&crop.bgra, crop.width, crop.height);
            on_ui(move |app| app.ocr_done(result));
        });
    }

    fn ocr_done(&mut self, result: Result<String, String>) {
        match result {
            Ok(text) if text.is_empty() => self.show_toast("scan", "Nenhum texto encontrado · tente uma região maior"),
            Ok(text) => {
                if test_dir().is_some() {
                    test_action(&format!("ocr {} caracteres", text.chars().count()));
                } else {
                    ventude_win::clipboard::set_text(&text);
                }
                let preview: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
                self.show_toast("scan", &format!("Texto copiado ({} caracteres): {preview}", text.chars().count()));
            }
            Err(e) => self.show_toast("alert", &format!("Não deu para ler o texto: {e}")),
        }
    }

    pub fn close_capture(&mut self) {
        for c in self.tools.windows.drain(..) {
            let _ = c.window.hide();
        }
        if let Some(ui) = self.ui()
            && !self.user_hidden
        {
            let _ = ui.show();
        }
    }
}
