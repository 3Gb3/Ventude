//! Cortina de energia ("Até logo!" antes de desligar, "Bom dia!" ao ligar) e a Tela de bloqueio do
//! Ventude. As duas cobrem todos os monitores com janelas próprias.
//!
//! Segurança da tela de bloqueio: o Windows não deixa nenhum app desenhar a tela de senha, então a
//! senha continua com ele: ao primeiro toque, a tela chama o bloqueio de verdade (LockWorkStation).
//! No modo de teste nada disso acontece de verdade: vira uma linha em `acao.txt`.

use std::time::{Duration, Instant};

use chrono::{Local, Timelike};
use slint::{ComponentHandle, Timer, TimerMode};
use ventude_core::{apps, fmt};
use ventude_win::power;

use super::launcher::later;
use super::{App, activate, display_name, greeting, test_action, test_dir, with_app};
use crate::{Curtain, LockScreen};

const DIM: f32 = 0.9;
const INTRO_MS: u64 = 450;
const GO_MS: u64 = 320;
const OUT_MS: u64 = 650;
const CANCEL_MS: u64 = 380;
const ERROR_MS: u64 = 2600;
/// Se o desligar não acontecer (cancelado pelo Windows), a cortina sai sozinha.
const SAFETY_MS: u64 = 15_000;
const GREET_MS: u64 = 1900;
/// Só saúda logo depois de ligar o PC.
const GREET_UPTIME: f64 = 240.0;
/// Mexer logo depois que a tela apareceu sozinha não pede senha.
const GRACE_S: f64 = 5.0;
/// Ignora o "eco" do clique/tecla que pediu o bloqueio.
const ARM_DELAY_S: f64 = 0.6;
const LOCK_FADE_MS: u64 = 520;

struct Farewell {
    key: &'static str,
    title: &'static str,
    subtitle: &'static str,
    icon: &'static str,
    hold_ms: u64,
    resumes: bool,
    rest_ms: u64,
}

const FAREWELLS: &[Farewell] = &[
    Farewell { key: "shutdown", title: "Até logo!", subtitle: "Desligando o computador…", icon: "power", hold_ms: 1900, resumes: false, rest_ms: 900 },
    Farewell { key: "restart", title: "Já volto!", subtitle: "Reiniciando o computador…", icon: "rotate-cw", hold_ms: 1700, resumes: false, rest_ms: 900 },
    Farewell {
        key: "update_restart",
        title: "Já volto!",
        subtitle: "Instalando as atualizações e reiniciando · não desligue o PC",
        icon: "refresh-badge",
        hold_ms: 2200,
        resumes: false,
        rest_ms: 900,
    },
    Farewell {
        key: "update_shutdown",
        title: "Até logo!",
        subtitle: "Instalando as atualizações e desligando · não desligue o PC",
        icon: "power-badge",
        hold_ms: 2200,
        resumes: false,
        rest_ms: 900,
    },
    Farewell { key: "sleep", title: "Até daqui a pouco!", subtitle: "Suspendendo…", icon: "moon", hold_ms: 1300, resumes: true, rest_ms: 1500 },
    Farewell { key: "hibernate", title: "Até mais tarde!", subtitle: "Hibernando · tudo fica do jeito que está", icon: "hibernation", hold_ms: 1500, resumes: true, rest_ms: 1800 },
    Farewell { key: "logoff", title: "Até a próxima, {name}!", subtitle: "Saindo da sessão…", icon: "log-out", hold_ms: 1700, resumes: false, rest_ms: 900 },
];

/// "Até a próxima, {name}!" com o primeiro nome; sem nome conhecido, só "Até a próxima!".
pub fn with_name(template: &str, name: &str) -> String {
    let first = apps::first_name(name);
    if name.trim().is_empty() || first == "Você" {
        return template.replace(", {name}", "").replace("{name}", "").trim().to_string();
    }
    template.replace("{name}", &first)
}

#[derive(Default)]
pub struct FxState {
    curtains: Vec<Curtain>,
    /// "" | intro | run | rest | gone | error | greet | out | cancel
    phase: &'static str,
    key: String,
    seq: u64,
    locks: Vec<LockScreen>,
    lock_active: bool,
    lock_auto: bool,
    lock_preview: bool,
    lock_leaving: bool,
    lock_shown: Option<Instant>,
    lock_tick: Option<u32>,
    lock_timer: Option<Timer>,
    lock_clock: String,
}

impl FxState {
    pub fn active(&self) -> bool {
        !self.phase.is_empty()
    }

    pub fn lock_active(&self) -> bool {
        self.lock_active
    }

    /// Janelas para a foto do teste.
    pub fn curtain_window(&self) -> Option<&slint::Window> {
        self.curtains.first().map(|c| c.window())
    }

    pub fn lock_window(&self) -> Option<&slint::Window> {
        self.locks.first().map(|c| c.window())
    }
}

/// Monitores com o principal (o da ilha) marcado.
fn screens(index: i64) -> Vec<(ventude_surface::Monitor, bool)> {
    let monitors = ventude_surface::monitors();
    let primary = if (index as usize) < monitors.len() { index as usize } else { 0 };
    monitors.into_iter().enumerate().map(|(i, m)| (m, i == primary)).collect()
}

/// Cobre o monitor inteiro (no teste, longe da tela).
fn cover(window: &slint::Window, monitor: &ventude_surface::Monitor, slot: i32) {
    let (x, y, w, h) = monitor.rect;
    let (lw, lh) = (w as f32 / monitor.scale, h as f32 / monitor.scale);
    if test_dir().is_some() {
        ventude_surface::place(window, -32000, 4000 + slot * 2400, lw, lh);
    } else {
        ventude_surface::place(window, x, y, lw, lh);
    }
}

impl App {
    // ---------- energia ----------

    /// Bloquear, suspender, desligar… Bloquear abre a tela do Ventude; o resto passa pela cortina
    /// ("Até logo!") quando a animação está ligada.
    pub fn request_power(&mut self, key: &str) -> String {
        if key == "lock" {
            self.show_lock(false, false);
            return String::new();
        }
        if self.settings.power_animation && self.play_farewell(key) {
            return String::new();
        }
        let (ok, message) = self.run_power(key);
        let title = power::by_key(key).map(|a| a.title).unwrap_or(key);
        if !ok {
            format!("Não deu: {message}")
        } else if matches!(key, "sleep" | "hibernate") {
            String::new()
        } else {
            format!("{title}…")
        }
    }

    /// A ação de verdade (no teste, só registra).
    fn run_power(&self, key: &str) -> (bool, String) {
        if test_dir().is_some() {
            test_action(&format!("energia {key}"));
            return (true, String::new());
        }
        power::run(key)
    }

    fn open_curtains(&mut self, focus: bool) {
        self.close_curtains();
        for (slot, (monitor, primary)) in screens(self.settings.monitor_index).into_iter().enumerate() {
            let Ok(c) = Curtain::new() else { continue };
            c.set_primary(primary);
            c.on_cancel(|| with_app(App::cancel_farewell));
            cover(c.window(), &monitor, slot as i32);
            let _ = c.show();
            ventude_surface::raise(c.window());
            if focus && primary {
                ventude_surface::set_activatable(c.window(), true);
                activate(c.window());
            }
            self.fx.curtains.push(c);
        }
    }

    fn close_curtains(&mut self) {
        for c in self.fx.curtains.drain(..) {
            let _ = c.hide();
        }
        self.fx.phase = "";
    }

    fn each_curtain(&self, f: impl Fn(&Curtain)) {
        for c in &self.fx.curtains {
            f(c);
        }
    }

    /// Roda `f` depois de `ms` se a cortina ainda estiver na mesma fase.
    fn fx_after(&mut self, ms: u64, f: impl FnOnce(&mut App) + 'static) {
        self.fx.seq += 1;
        let seq = self.fx.seq;
        later(Duration::from_millis(ms), move |app| {
            if app.fx.seq == seq {
                f(app);
            }
        });
    }

    fn play_farewell(&mut self, key: &str) -> bool {
        let Some(fw) = FAREWELLS.iter().find(|f| f.key == key) else { return false };
        if self.fx.active() {
            return false;
        }
        self.dismiss_launcher();
        self.open_curtains(true);
        if self.fx.curtains.is_empty() {
            return false;
        }
        self.fx.key = key.to_string();
        self.fx.phase = "intro";
        let title = with_name(fw.title, &display_name());
        let hold = fw.hold_ms;
        self.each_curtain(|c| {
            c.set_heading(title.as_str().into());
            c.set_subtitle(fw.subtitle.into());
            c.set_symbol(fw.icon.into());
            c.set_switch_on(true);
            c.set_error(false);
            c.set_show_progress(true);
            c.set_cancellable(true);
            c.set_fade_ms(INTRO_MS as i32);
            c.set_progress_ms(hold as i32);
        });
        // Um quadro depois de aparecer, para a transição acontecer.
        self.fx_after(30, move |app| {
            app.each_curtain(|c| {
                c.set_level(DIM);
                c.set_text_alpha(1.0);
                c.set_progress(1.0);
            });
            app.fx_after(hold.max(INTRO_MS) + 120, App::farewell_go);
        });
        true
    }

    fn cancel_farewell(&mut self) {
        if self.fx.phase != "intro" {
            return;
        }
        self.fx.phase = "cancel";
        self.each_curtain(|c| {
            c.set_cancellable(false);
            c.set_fade_ms(CANCEL_MS as i32);
            c.set_level(0.0);
            c.set_text_alpha(0.0);
            c.set_progress_ms(CANCEL_MS as i32);
            c.set_progress(0.0);
        });
        self.fx_after(CANCEL_MS + 40, App::close_curtains);
    }

    /// O interruptor apaga e a ação acontece.
    fn farewell_go(&mut self) {
        if self.fx.phase != "intro" {
            return;
        }
        self.fx.phase = "run";
        let gesture = match self.fx.key.as_str() {
            "shutdown" | "update_shutdown" => "shutdown",
            "restart" | "update_restart" => "restart",
            other => other,
        }
        .to_string();
        self.each_curtain(|c| {
            c.set_cancellable(false);
            c.set_switch_on(false);
            c.set_gesture(gesture.as_str().into());
            c.set_go(1.0);
            if gesture == "shutdown" {
                c.set_fade_ms(GO_MS as i32);
                c.set_level(1.0);
            }
        });
        self.fx_after(GO_MS, |app| {
            let key = app.fx.key.clone();
            let Some(fw) = FAREWELLS.iter().find(|f| f.key == key) else { return app.close_curtains() };
            let (ok, message) = app.run_power(&key);
            if !ok {
                app.fx.phase = "error";
                let message = if message.is_empty() { "O Windows recusou o pedido.".to_string() } else { message };
                app.each_curtain(|c| {
                    c.set_gesture("".into());
                    c.set_go(0.0);
                    c.set_calm(1.0);
                    c.set_error(true);
                    c.set_symbol("alert".into());
                    c.set_heading("Não deu".into());
                    c.set_subtitle(message.as_str().into());
                    c.set_show_progress(false);
                });
                app.fx_after(ERROR_MS, App::fade_out_curtains);
            } else if fw.resumes || test_dir().is_some() {
                app.fx.phase = "rest";
                app.fx_after(fw.rest_ms, App::fade_out_curtains);
            } else {
                app.fx.phase = "gone";
                app.each_curtain(|c| c.set_show_progress(false));
                app.fx_after(SAFETY_MS, App::fade_out_curtains);
            }
        });
    }

    fn fade_out_curtains(&mut self) {
        self.fx.phase = "out";
        self.each_curtain(|c| {
            c.set_fade_ms(OUT_MS as i32);
            c.set_level(0.0);
            c.set_text_alpha(0.0);
        });
        self.fx_after(OUT_MS + 60, App::close_curtains);
    }

    /// "Bom dia, Fulano!" logo depois de ligar o PC (com a Doca e a animação ligadas).
    pub fn maybe_greet(&mut self) {
        let forced = std::env::var("VENTUDE_TEST_OPEN").is_ok_and(|v| v.contains("greet"));
        if !forced {
            let s = &self.settings;
            if !(s.shell_greeting && s.power_animation && self.dock_wanted()) || power::uptime_seconds() > GREET_UPTIME || test_dir().is_some() {
                return;
            }
        }
        if self.fx.active() {
            return;
        }
        let now = Local::now();
        let name = display_name();
        let title = with_name(&format!("{}, {{name}}!", greeting(now.hour())), &name);
        let when = format!("{}, {}", fmt::weekday_name(now.date_naive()), fmt::long_date(now.date_naive()));
        let detail = self.forecast.as_ref().map(|f| format!("{}° e {}", f.temp.round(), f.description().to_lowercase()));
        let subtitle = match detail {
            Some(d) => format!("{when} · {d}"),
            None => when,
        };
        let icon = if (5..18).contains(&now.hour()) { "sun" } else { "moon" };
        self.open_curtains(false);
        if self.fx.curtains.is_empty() {
            return;
        }
        self.fx.phase = "greet";
        self.each_curtain(|c| {
            c.set_heading(title.as_str().into());
            c.set_subtitle(subtitle.as_str().into());
            c.set_symbol(icon.into());
            c.set_switch_on(false);
            c.set_show_progress(false);
            c.set_cancellable(false);
            c.set_fade_ms(0);
            c.set_level(DIM);
        });
        self.fx_after(60, |app| {
            app.each_curtain(|c| {
                c.set_text_alpha(1.0);
                c.set_switch_on(true);
            });
            app.fx_after(GREET_MS, App::fade_out_curtains);
        });
    }

    // ---------- tela de bloqueio ----------

    pub fn show_lock(&mut self, auto: bool, preview: bool) {
        if self.fx.lock_active {
            return;
        }
        self.dismiss_launcher();
        self.fx.lock_active = true;
        self.fx.lock_auto = auto;
        self.fx.lock_preview = preview;
        self.fx.lock_leaving = false;
        self.fx.lock_shown = Some(Instant::now());
        self.fx.lock_tick = power::last_input_tick();
        self.fx.lock_clock.clear();
        for (slot, (monitor, primary)) in screens(self.settings.monitor_index).into_iter().enumerate() {
            let Ok(w) = LockScreen::new() else { continue };
            w.set_primary(primary);
            w.set_fade_ms(LOCK_FADE_MS as i32);
            w.on_input(|| with_app(App::lock_input));
            cover(w.window(), &monitor, slot as i32 + 4);
            let _ = w.show();
            ventude_surface::raise(w.window());
            if primary {
                ventude_surface::set_activatable(w.window(), true);
                activate(w.window());
            }
            self.fx.locks.push(w);
        }
        self.update_lock();
        later(Duration::from_millis(30), |app| {
            for w in &app.fx.locks {
                w.set_level(1.0);
            }
        });
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, Duration::from_millis(120), || with_app(App::lock_poll));
        self.fx.lock_timer = Some(timer);
    }

    /// Relógio, clima, música e avisos da tela de bloqueio.
    fn update_lock(&mut self) {
        let now = Local::now();
        let time = fmt::clock(now.hour(), now.minute(), self.settings.clock_24h);
        if time == self.fx.lock_clock && !self.fx.locks.is_empty() && self.fx.lock_shown.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            // Só o aviso de "mexa para voltar" muda com o tempo.
            let hint = self.lock_hint();
            for w in &self.fx.locks {
                w.set_hint(hint.as_str().into());
            }
            return;
        }
        self.fx.lock_clock = time.clone();
        let date = format!("{}, {}", fmt::weekday_name(now.date_naive()), fmt::long_date(now.date_naive()));
        let (weather, weather_icon) = match self.forecast.as_ref() {
            Some(f) => (format!("{}° · {}", f.temp.round(), f.description()), f.icon().to_string()),
            None => (String::new(), String::new()),
        };
        let (title, artist) = self.media_state.as_ref().map(|m| (m.title.clone(), m.artist.clone())).unwrap_or_default();
        let unread = self.unread_total();
        let notices = match unread {
            0 => String::new(),
            1 => "1 aviso novo".to_string(),
            n => format!("{n} avisos novos"),
        };
        let hint = self.lock_hint();
        for w in &self.fx.locks {
            w.set_time(time.as_str().into());
            w.set_date(date.as_str().into());
            w.set_weather(weather.as_str().into());
            w.set_weather_icon(weather_icon.as_str().into());
            w.set_music_title(title.as_str().into());
            w.set_music_artist(artist.as_str().into());
            if let Some(art) = self.art.as_ref() {
                w.set_art(art.clone());
            }
            w.set_has_art(self.art.is_some());
            w.set_notices(notices.as_str().into());
            w.set_hint(hint.as_str().into());
        }
    }

    fn lock_hint(&self) -> String {
        let elapsed = self.fx.lock_shown.map_or(0.0, |t| t.elapsed().as_secs_f64());
        if self.fx.lock_preview {
            "Prévia · aperte uma tecla ou clique para voltar".into()
        } else if self.fx.lock_auto && elapsed < GRACE_S {
            "Mexa o mouse para voltar".into()
        } else if self.settings.lock_require_password {
            "Aperte uma tecla ou clique para desbloquear com a senha do Windows".into()
        } else {
            "Aperte uma tecla ou clique para voltar".into()
        }
    }

    /// Toques que não chegam às janelas (outro app com foco): a marca do último toque mudou.
    fn lock_poll(&mut self) {
        if !self.fx.lock_active || self.fx.lock_leaving {
            return;
        }
        self.update_lock();
        if test_dir().is_some() {
            return; // no teste, o mouse de quem está usando o PC não conta
        }
        let tick = power::last_input_tick();
        if tick.is_some() && self.fx.lock_tick.is_some() && tick != self.fx.lock_tick {
            self.lock_input();
        }
    }

    fn lock_input(&mut self) {
        if !self.fx.lock_active || self.fx.lock_leaving {
            return;
        }
        let elapsed = self.fx.lock_shown.map_or(0.0, |t| t.elapsed().as_secs_f64());
        if elapsed < ARM_DELAY_S {
            self.fx.lock_tick = power::last_input_tick();
            return;
        }
        let in_grace = self.fx.lock_auto && elapsed < GRACE_S;
        if self.settings.lock_require_password && !in_grace && !self.fx.lock_preview {
            if test_dir().is_some() {
                test_action("bloquear o windows");
            } else {
                let _ = power::run("lock");
            }
            // A tela de senha do Windows já está por cima: tira a nossa logo depois.
            self.fx.lock_leaving = true;
            later(Duration::from_millis(900), App::hide_lock_now);
            return;
        }
        self.fx.lock_leaving = true;
        for w in &self.fx.locks {
            w.set_level(0.0);
        }
        later(Duration::from_millis(LOCK_FADE_MS + 40), App::hide_lock_now);
    }

    fn hide_lock_now(&mut self) {
        self.fx.lock_timer = None;
        for w in self.fx.locks.drain(..) {
            let _ = w.hide();
        }
        self.fx.lock_active = false;
        self.fx.lock_leaving = false;
    }

    /// Bloqueio sozinho depois de N minutos parado (nunca com Cafeína, tela cheia ou vídeo tocando).
    pub fn lock_check_idle(&mut self) {
        if test_dir().is_some() || self.fx.lock_active() || self.fx.active() {
            return;
        }
        let minutes = self.settings.lock_after_min;
        let idle = power::idle_seconds();
        if !power::should_auto_lock(idle, minutes, false) {
            return;
        }
        let own = std::process::id();
        let fullscreen = ventude_surface::monitors().iter().any(|m| {
            let (x, y, w, h) = m.rect;
            ventude_win::taskbar::is_fullscreen((x, y, x + w, y + h), own)
        });
        if self.caffeine || fullscreen || power::display_required() {
            return;
        }
        self.show_lock(true, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn farewell_names() {
        assert_eq!(with_name("Até a próxima, {name}!", "Gabriel Conci"), "Até a próxima, Gabriel!");
        assert_eq!(with_name("Até a próxima, {name}!", ""), "Até a próxima!");
        assert!(FAREWELLS.iter().all(|f| power::by_key(f.key).is_some()));
        assert!(power::should_auto_lock(301.0, 5, false));
        assert!(!power::should_auto_lock(301.0, 0, false));
        assert!(!power::should_auto_lock(301.0, 5, true));
        assert!(!power::should_auto_lock(299.0, 5, false));
    }
}
