//! Eco nos monitores secundários: uma pílula passiva só com o relógio, no topo de cada tela
//! que não tem a ilha. Não pega clique nem foco. Porta de `ui/echo.py`.

use chrono::{Local, Timelike};
use slint::ComponentHandle;

use super::{App, fmt, test_dir};
use crate::EchoWindow;

const WIDTH: f32 = 120.0;
const HEIGHT: f32 = 38.0;

#[derive(Default)]
pub struct EchoState {
    windows: Vec<EchoWindow>,
}

impl EchoState {
    pub fn first(&self) -> Option<&slint::Window> {
        self.windows.first().map(|w| w.window())
    }
}

impl App {
    /// Cria, move ou some com os ecos conforme os monitores e a opção "Eco nos monitores secundários".
    pub fn sync_echoes(&mut self) {
        let monitors = ventude_surface::monitors();
        let island = (self.settings.monitor_index as usize).min(monitors.len().saturating_sub(1));
        let test = test_dir().is_some();
        let mut targets: Vec<_> = monitors.iter().enumerate().filter(|(i, _)| *i != island).map(|(_, m)| m.rect).collect();
        if test && std::env::var("VENTUDE_TEST_OPEN").is_ok_and(|w| w.contains("echo")) && targets.is_empty() {
            targets.push((-32000, 0, 1920, 1080)); // teste com um monitor só: um eco fora da tela
        }
        let want = self.settings.island_echo && !self.user_hidden;
        if !want || targets.is_empty() {
            for w in self.echo.windows.drain(..) {
                let _ = w.hide();
            }
            return;
        }
        while self.echo.windows.len() > targets.len() {
            if let Some(w) = self.echo.windows.pop() {
                let _ = w.hide();
            }
        }
        while self.echo.windows.len() < targets.len() {
            let Ok(w) = EchoWindow::new() else { return };
            self.echo.windows.push(w);
        }
        let time = self.echo_time();
        for (w, (x, y, width, _)) in self.echo.windows.iter().zip(targets) {
            w.set_time(time.as_str().into());
            let scale = ventude_surface::scale_at(x.max(-30000) + width / 2, y + 1);
            let px = if test { -32000 } else { x + (width - (WIDTH * scale).round() as i32) / 2 };
            let _ = w.show();
            ventude_surface::place(w.window(), px, y, WIDTH, HEIGHT);
            ventude_surface::set_click_through(w.window(), true);
            w.set_shown(1.0);
        }
    }

    fn echo_time(&self) -> String {
        let now = Local::now();
        fmt::clock(now.hour(), now.minute(), self.settings.clock_24h)
    }

    /// No tique de 1 s da ilha.
    pub fn echo_tick(&self) {
        if self.echo.windows.is_empty() {
            return;
        }
        let time = self.echo_time();
        for w in &self.echo.windows {
            if w.get_time().as_str() != time {
                w.set_time(time.as_str().into());
            }
        }
    }
}
