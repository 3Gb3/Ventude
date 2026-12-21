//! Efeito "buraco negro" da ilha (tecla Windows 3 vezes).
//!
//! Sumir: a ilha vira uma foto fatiada em tiras verticais. As das pontas são puxadas antes e mais
//! forte para o meio, tudo gira um pouco, um disco escuro com anel de luz cresce no centro e, no
//! fim, colapsa num ponto com um brilho rápido. Voltar: o mesmo filme de trás para frente.

use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{Color, FillRule, FilterQuality, GradientStop, Paint, PathBuilder, Pattern, Pixmap, Point, RadialGradient, Rect, SpreadMode, Transform};

use super::launcher::later;
use super::{App, test_dir, with_app};
use crate::HoleWindow;

const STRIPS: usize = 36;
/// Espaço em volta da ilha para o anel e as faíscas (px lógicos).
const PAD: f32 = 70.0;
const DURATION: Duration = Duration::from_millis(720);
const ACCENT: (u8, u8, u8) = (0x6E, 0xE7, 0xB7);

/// Quanto a tira na posição |u| (0 = meio, 1 = ponta) já foi sugada no instante t (0..1). As
/// pontas começam antes e terminam junto com o meio.
pub fn strip_progress(t: f32, u: f32) -> f32 {
    let u = u.abs().min(1.0);
    let delay = (1.0 - u) * 0.38;
    let local = ((t - delay) / (1.0 - delay).max(0.05)).clamp(0.0, 1.0);
    local * local * (3.0 - 2.0 * local)
}

fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgba8(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn circle(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, stops: Vec<GradientStop>) {
    let Some(path) = PathBuilder::from_circle(cx, cy, radius.max(0.1)) else { return };
    let Some(shader) = RadialGradient::new(Point::from_xy(cx, cy), 0.0, Point::from_xy(cx, cy), radius.max(0.1), stops, SpreadMode::Pad, Transform::identity())
    else {
        return;
    };
    let paint = Paint { shader, anti_alias: true, ..Default::default() };
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

/// Um quadro do efeito. `island` é a foto da ilha (pré-multiplicada), `scale` px por px lógico.
pub fn render(island: &Pixmap, t: f32, scale: f32) -> Option<Pixmap> {
    let pad = PAD * scale;
    let (w, h) = (island.width() as f32, island.height() as f32);
    let mut canvas = Pixmap::new((w + pad * 2.0).ceil() as u32, (h + pad * 2.0).ceil() as u32)?;
    let (cx, cy) = (canvas.width() as f32 / 2.0, canvas.height() as f32 / 2.0);
    let (ar, ag, ab) = ACCENT;

    // Disco: cresce até ~70% e encolhe a nada no fim.
    let grow = (t.min(1.0) * std::f32::consts::PI).sin().max(0.0).powf(0.8);
    let radius = h * 0.62 * grow;
    if radius >= 0.5 {
        circle(
            &mut canvas,
            cx,
            cy,
            radius * 2.6,
            vec![
                GradientStop::new(0.0, rgba(0, 0, 0, 0.0)),
                GradientStop::new(0.36, rgba(ar, ag, ab, 0.47 * grow)),
                GradientStop::new(0.5, rgba(140, 120, 255, 0.27 * grow)),
                GradientStop::new(1.0, rgba(0, 0, 0, 0.0)),
            ],
        );
        circle(
            &mut canvas,
            cx,
            cy,
            radius,
            vec![GradientStop::new(0.0, rgba(0, 0, 0, 1.0)), GradientStop::new(0.82, rgba(0, 0, 0, 0.98)), GradientStop::new(1.0, rgba(0, 0, 0, 0.0))],
        );
    }

    // Tiras da ilha, girando para dentro.
    if t < 0.995 {
        let strip_w = w / STRIPS as f32;
        let turn = Transform::from_translate(cx, cy).pre_concat(Transform::from_rotate(-38.0 * t * t));
        let opacity = (1.0 - t.powi(3)).max(0.0);
        for i in 0..STRIPS {
            let u = ((i as f32 + 0.5) / STRIPS as f32) * 2.0 - 1.0;
            let k = strip_progress(t, u);
            let x0 = -w / 2.0 + i as f32 * strip_w;
            let new_mid = (x0 + strip_w / 2.0) * (1.0 - k);
            let sx = (1.0 - k * 0.9).max(0.02);
            let sy = (1.0 - k * (0.55 + 0.45 * u.abs())).max(0.02);
            let bend = (k * std::f32::consts::PI).sin() * (h * 0.18) * (u * u) * if u > 0.0 { 0.4 } else { -0.4 };
            let (dw, dh) = (strip_w * sx + 0.6, h * sy);
            let (dx, dy) = (new_mid - strip_w * sx / 2.0, -h * sy / 2.0 + bend);
            let Some(rect) = Rect::from_xywh(dx, dy, dw, dh) else { continue };
            // A tira i da foto, esticada para o retângulo novo.
            let pattern = Transform::from_translate(dx, dy).pre_scale(dw / strip_w.max(0.01), sy).pre_translate(-(i as f32) * strip_w, 0.0);
            let shader = Pattern::new(island.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, opacity, pattern);
            let paint = Paint { shader, anti_alias: true, ..Default::default() };
            canvas.fill_rect(rect, &paint, turn, None);
        }
    }

    // Faíscas espiralando para o centro.
    if t > 0.02 && t < 0.98 {
        for n in 0..18 {
            let phase = (n as f32 * 0.618) % 1.0;
            let life = (t * 1.4 + phase) % 1.0;
            let dist = (1.0 - life) * (w * 0.55 + pad * 0.5);
            let angle = n as f32 * 2.4 + life * 5.5;
            let (x, y) = (cx + angle.cos() * dist, cy + angle.sin() * dist * 0.42);
            let alpha = (life * (1.0 - life) * 4.0 * (t * 3.0).min(1.0) * (1.0 - t) * 0.78).clamp(0.0, 1.0);
            let size = (1.2 + 1.8 * (1.0 - life)) * scale;
            if let Some(path) = PathBuilder::from_circle(x, y, size) {
                let mut paint = Paint::default();
                paint.set_color(rgba(ar, ag, ab, alpha));
                paint.anti_alias = true;
                canvas.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    // Brilho no finalzinho.
    if t >= 0.86 {
        let k = (t - 0.86) / 0.14;
        let s = (k * std::f32::consts::PI).sin();
        circle(&mut canvas, cx, cy, (3.0 + 10.0 * s) * 2.0 * scale, vec![GradientStop::new(0.0, rgba(255, 255, 255, s)), GradientStop::new(1.0, rgba(255, 255, 255, 0.0))]);
    }
    Some(canvas)
}

#[derive(Default)]
pub struct HoleState {
    ui: Option<HoleWindow>,
    timer: Option<slint::Timer>,
}

impl HoleState {
    pub fn window(&self) -> Option<&slint::Window> {
        self.ui.as_ref().filter(|u| u.window().is_visible()).map(|u| u.window())
    }
}

/// Recorta a parte desenhada (alfa > 0) da foto da janela: (x, y, pixmap).
fn crop_drawn(shot: &SharedPixelBuffer<Rgba8Pixel>) -> Option<(u32, u32, Pixmap)> {
    let (w, h) = (shot.width(), shot.height());
    let px = shot.as_slice();
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if px[(y * w + x) as usize].a > 8 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut out = Pixmap::new(x1 - x0, y1 - y0)?;
    let data = out.data_mut();
    for y in y0..y1 {
        for x in x0..x1 {
            let p = px[(y * w + x) as usize];
            let a = p.a as u32;
            let o = (((y - y0) * (x1 - x0) + (x - x0)) * 4) as usize;
            // Slint entrega RGBA comum; o tiny-skia guarda pré-multiplicado.
            data[o] = (p.r as u32 * a / 255) as u8;
            data[o + 1] = (p.g as u32 * a / 255) as u8;
            data[o + 2] = (p.b as u32 * a / 255) as u8;
            data[o + 3] = p.a;
        }
    }
    Some((x0, y0, out))
}

impl App {
    /// Win 3 vezes: a ilha some num buraco negro (ou volta dele).
    pub fn toggle_hole(&mut self) {
        let hiding = !self.user_hidden;
        if self.hole.timer.is_some() {
            return;
        }
        if self.settings.animation == "off" {
            self.set_user_hidden(hiding);
            return;
        }
        let Some(ui) = self.ui() else { return };
        if hiding && !ui.window().is_visible() {
            self.set_user_hidden(true);
            return;
        }
        // A foto: na ida, a ilha como está agora; na volta, mostra escondida um quadro para fotografar.
        let Some((ox, oy, scale)) = ventude_surface::window_origin(ui.window()) else { return };
        let shot = ui.window().take_snapshot().ok();
        let Some((cx, cy, island)) = shot.as_ref().and_then(crop_drawn) else {
            self.set_user_hidden(hiding);
            return;
        };
        if hiding {
            self.set_user_hidden(true);
        }
        let Ok(hole) = HoleWindow::new() else {
            self.set_user_hidden(hiding);
            return;
        };
        let pad = (PAD * scale) as i32;
        let x = if test_dir().is_some() { -32000 } else { ox + cx as i32 - pad };
        let y = oy + cy as i32 - pad;
        let (w, h) = (island.width() as f32 + pad as f32 * 2.0, island.height() as f32 + pad as f32 * 2.0);
        ventude_surface::place(hole.window(), x, y, w / scale, h / scale);
        let frame = move |t: f32| -> Image {
            let t = if hiding { t } else { 1.0 - t };
            match render(&island, t, scale) {
                Some(p) => {
                    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(p.data(), p.width(), p.height());
                    Image::from_rgba8_premultiplied(buffer)
                }
                None => Image::default(),
            }
        };
        hole.set_frame(frame(0.0));
        let _ = hole.show();
        let start = Instant::now();
        let weak = hole.as_weak();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || {
            let Some(hole) = weak.upgrade() else { return };
            let t = (start.elapsed().as_secs_f32() / DURATION.as_secs_f32()).min(1.0);
            hole.set_frame(frame(t));
            if t >= 1.0 {
                with_app(move |app| app.hole_done(hiding));
            }
        });
        self.hole.ui = Some(hole);
        self.hole.timer = Some(timer);
    }

    fn hole_done(&mut self, hiding: bool) {
        self.hole.timer = None;
        if !hiding {
            self.set_user_hidden(false);
        }
        // Um quadro depois, para a ilha já estar na tela quando o efeito some.
        later(Duration::from_millis(30), |app| {
            if let Some(ui) = app.hole.ui.take() {
                let _ = ui.hide();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_go_first() {
        assert!(strip_progress(0.3, 1.0) > strip_progress(0.3, 0.0));
        assert_eq!(strip_progress(1.0, 0.0), 1.0);
        assert_eq!(strip_progress(0.0, 1.0), 0.0);
    }

    #[test]
    fn frames_render() {
        let mut island = Pixmap::new(200, 40).unwrap();
        island.fill(Color::from_rgba8(20, 20, 20, 255));
        for t in [0.0, 0.5, 0.9, 1.0] {
            let frame = render(&island, t, 1.0).unwrap();
            assert_eq!((frame.width(), frame.height()), (340, 180));
        }
        // No meio do caminho há algo desenhado no centro (o disco).
        let mid = render(&island, 0.5, 1.0).unwrap();
        let center = mid.pixel(170, 90).unwrap();
        assert!(center.alpha() > 200);
    }
}
