//! A ilha: pílula (hora, música, clima, métricas, anéis das IAs) e painel (Início, IAs, Sistema,
//! Som, Agenda, Tarefas, Clima, Mercado e Notícias), com cada serviço na sua thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, Timelike};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};
use ventude_core::config::Settings;
use ventude_core::{Store, apps, fmt, paths};
use ventude_limits::{Report, Window};
use ventude_services::{market, news, weather};
use ventude_win::audio::{self, Audio, AudioState};
use ventude_win::hardware::{self, Monitor, Sampler, Snapshot};
use ventude_win::media::{self, Media, MediaState};

use crate::command::{self, Action};
use crate::host::{Host, HostEvent};
use crate::ipc;
use crate::limits::{Event, Job, Limits};
use crate::{
    AppVolume, CalDay, CalEvent, DayData, DayWeather, DeviceData, EventData, HourWeather, Island, LimitData, MediaData, MenuItem, MetricData, RingData, RowData,
    QuickTile, TabData, TaskData, TrayMenu, WeatherData,
};

/// Largura e altura lógicas da janela: o painel aberto (860 × 568) com folga para a sombra.
const SURFACE: (f32, f32) = (920.0, 620.0);

/// Cores dos anéis, como `theme.PROVIDER_COLORS`.
const PROVIDER_COLORS: &[(&str, u32)] = &[
    ("claude", 0xE8916D),
    ("antigravity", 0x7CA8FF),
    ("grok", 0xB79EFF),
    ("codex", 0xD9DEE6),
    ("cursor", 0xF592BC),
    ("copilot", 0x5ED6E8),
];
/// Páginas da ilha: chave, nome e ícone.
const PAGES: &[(&str, &str, &str)] = &[
    ("home", "Início", "home"),
    ("limits", "IAs", "gauge"),
    ("hardware", "Sistema", "cpu"),
    ("audio", "Áudio", "volume"),
    ("shortcuts", "Atalhos", "apps"),
    ("shelf", "Estante", "inbox"),
    ("agenda", "Calendário", "calendar"),
    ("tasks", "Tarefas", "check-square"),
    ("weather", "Clima", "cloud-sun"),
    ("market", "Mercado", "chart"),
    ("news", "Notícias", "news"),
];
/// Abas da ilha: páginas irmãs dividem uma aba só (ativa, ela mostra os nomes lado a lado).
const TAB_GROUPS: &[&[&str]] = &[&["home"], &["limits"], &["hardware", "audio"], &["shelf", "shortcuts"], &["agenda", "tasks"], &["weather"], &["market", "news"]];
const WEATHER_EVERY: Duration = Duration::from_secs(20 * 60);
const FEED_EVERY: Duration = Duration::from_secs(5 * 60);
const TOAST_FOR: Duration = Duration::from_secs(5);
const MENU_WIDTH: f32 = 248.0;

#[path = "launcher.rs"]
mod launcher;
use launcher::LauncherState;
#[path = "dock.rs"]
mod dock;
use dock::{DockState, PreviewState};
#[path = "prefs.rs"]
mod prefs;
use prefs::PrefsState;
#[path = "fx.rs"]
mod fx;
use fx::FxState;
#[path = "center.rs"]
mod center;
use center::CenterState;
#[path = "upgrade.rs"]
mod upgrade;
use upgrade::UpdateState;
#[path = "pages.rs"]
mod pages;
use pages::PagesState;
#[path = "tools.rs"]
mod tools;
use tools::ToolsState;
#[path = "hole.rs"]
mod hole;
use hole::HoleState;
#[path = "echo.rs"]
mod echo;
use echo::EchoState;
pub use dock::recover_taskbar;

/// De quem é o menu de botão direito aberto agora.
enum MenuCtx {
    Tray,
    Launcher { kind: String, target: String, label: String },
    Dock { index: usize, key: String },
    /// Bloco das abas Atalhos ou Estante.
    Page { page: String, id: i64 },
    /// Central de Energia do painel.
    Power,
}

fn provider_color(provider: &str) -> Color {
    let rgb = PROVIDER_COLORS.iter().find(|(k, _)| *k == provider).map(|(_, c)| *c).unwrap_or(0xA8AFBF);
    Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// Modo de teste (`VENTUDE_ISLAND_TEST=<pasta>`): a janela fica fora da tela e grava, a cada
/// 0,5 s, a própria imagem (`ilha.rgba` + `ilha.txt` com largura, altura e o HWND) nessa pasta.
pub fn test_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("VENTUDE_ISLAND_TEST").map(Into::into)
}

fn snapshot(ui: &Island, dir: &std::path::Path) {
    snapshot_window(ui.window(), dir, "ilha");
}

/// Teste: a ação com efeito fora do sandbox vira uma linha em `acao.txt`.
fn test_action(line: &str) {
    if let Some(dir) = test_dir() {
        log::info!("teste: {line}");
        let _ = std::fs::write(dir.join("acao.txt"), line);
    }
}

/// Roda depois de `ms` milissegundos, fora do App.
fn later_ms(ms: u64, f: impl FnOnce() + 'static) {
    Timer::single_shot(Duration::from_millis(ms), f);
}

/// Teste: a imagem da janela (`<nome>.rgba`) e `<nome>.txt` com largura, altura e o HWND.
fn snapshot_window(window: &slint::Window, dir: &std::path::Path, name: &str) {
    if !window.is_visible() {
        return;
    }
    let Ok(shot) = window.take_snapshot() else { return };
    let bytes: Vec<u8> = shot.as_slice().iter().flat_map(|p| [p.r, p.g, p.b, p.a]).collect();
    let _ = std::fs::write(dir.join(format!("{name}.rgba")), bytes);
    let info = format!("{} {} {}", shot.width(), shot.height(), ventude_surface::hwnd_of(window));
    let _ = std::fs::write(dir.join(format!("{name}.txt")), info);
}

/// Traz a janela para a frente e pega o teclado. No modo de teste nunca (não rouba o foco de
/// quem está usando o PC).
fn activate(window: &slint::Window) {
    if test_dir().is_none() {
        ventude_surface::activate(window);
    }
}

const MASTER: &str = "\0master";
const MIC: &str = "\0mic";
/// Por quanto tempo uma leitura do Windows não mexe no volume que a pessoa acabou de mudar.
const AUDIO_HOLD: Duration = Duration::from_millis(300);

/// Atualiza o mixer sem recriar as linhas: a ordem da tela fica, os novos entram no fim, os que
/// fecharam saem, e o volume de quem está sendo mexido (`held`) não volta atrás.
fn merge_apps(shown: &VecModel<AppVolume>, mut fresh: Vec<AppVolume>, held: impl Fn(&str) -> bool) {
    for row in (0..shown.row_count()).rev() {
        let Some(old) = shown.row_data(row) else { continue };
        match fresh.iter().position(|a| a.key == old.key) {
            None => drop(shown.remove(row)),
            Some(i) => {
                let mut new = fresh.remove(i);
                if held(&new.key) {
                    (new.level, new.muted) = (old.level, old.muted);
                }
                if new != old {
                    shown.set_row_data(row, new);
                }
            }
        }
    }
    shown.extend(fresh);
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// Roda `f` com o App na thread da interface (chamável de qualquer thread).
fn on_ui(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

/// Ritmo da leitura de hardware: ao vivo (aba Sistema ou métricas na pílula), só avisos, ou nada.
#[derive(Clone, Copy, PartialEq, Debug)]
enum HwMode {
    Live { detail: bool },
    Alerts,
    Off,
}

/// Linha de Mercado/Notícias montada na thread de rede (sem tipos do Slint, que não são `Send`).
struct Row {
    title: String,
    detail: String,
    value: String,
    change: f64,
    link: String,
}

impl Row {
    fn data(self) -> RowData {
        RowData {
            title: self.title.into(),
            detail: self.detail.into(),
            value: self.value.into(),
            up: self.change > 0.0,
            down: self.change < 0.0,
            link: self.link.into(),
        }
    }
}

struct App {
    ui: slint::Weak<Island>,
    store: Option<Store>,
    settings: Settings,
    /// Linhas do mixer (sempre o mesmo modelo: trocá-lo solta a barra no meio do arrasto).
    apps_model: Rc<VecModel<AppVolume>>,
    /// App do mixer → chave do ícone no cache do Lançador.
    app_icons: HashMap<String, String>,
    /// Volumes mexidos há pouco pela tela.
    audio_hold: HashMap<String, Instant>,
    /// Mês e dia abertos no calendário (None = hoje).
    cal_month: Option<NaiveDate>,
    cal_day: Option<NaiveDate>,
    limits: Limits,
    limits_status: String,
    media: Option<Media>,
    media_state: Option<MediaState>,
    lyrics: Option<ventude_services::lyrics::Lyrics>,
    lyrics_key: String,
    lyrics_pending: std::collections::HashSet<String>,
    art: Option<Image>,
    audio: Option<Audio>,
    forecast: Option<weather::Forecast>,
    located: Option<weather::Place>,
    weather_busy: bool,
    monitor: Monitor,
    hw: Sender<HwMode>,
    hw_mode: HwMode,
    caffeine: bool,
    /// Bluetooth ligado (None: sem adaptador) e o nome do Wi-Fi, lidos ao abrir os Controles.
    wifi_name: Option<String>,
    toast_until: Option<Instant>,
    feeds_at: HashMap<&'static str, Instant>,
    host: Option<Host>,
    menu: Option<TrayMenu>,
    tray_tip: String,
    /// Escondida pela bandeja (não volta sozinha) ou pela tela cheia (volta quando ela sai).
    user_hidden: bool,
    auto_hidden: bool,
    ipc_recent: Vec<Instant>,
    launcher: LauncherState,
    dock: DockState,
    previews: PreviewState,
    prefs: PrefsState,
    fx: FxState,
    center: CenterState,
    update: UpdateState,
    pages: PagesState,
    tools: ToolsState,
    hole: HoleState,
    echo: EchoState,
    menu_ctx: MenuCtx,
    /// Timer e Pomodoro (aparecem na pílula).
    countdown: ventude_core::timer::Timer,
    /// Cafeína com prazo ("cafeina 2h").
    caffeine_until: Option<Instant>,
    /// O Windows Update espera reiniciar (mostra "Atualizar e reiniciar").
    power_pending: bool,
    /// Última página aberta em cada aba de grupo (chave da primeira página do grupo).
    tab_memory: HashMap<&'static str, String>,
    volume_flash_seq: u64,
    keys: Option<ventude_win::keys::KeyboardHook>,
    _timers: Vec<Timer>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Roda `f` com o App. Se o App já está em uso (um callback disparado de dentro de outro, como o
/// Windows avisando que a janela ativou no meio de um `activate`), roda logo depois, na vez dele.
/// Como [`with_app`], mas devolve o resultado na hora (`None` se o app estiver ocupado).
fn with_app_ret<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut guard| guard.as_mut().map(f)))
}

fn with_app(f: impl FnOnce(&mut App) + 'static) {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut guard) => {
            if let Some(app) = guard.as_mut() {
                f(app);
            }
        }
        Err(_) => Timer::single_shot(Duration::ZERO, move || with_app(f)),
    });
}

/// Nome que aparece no Início (nome completo da conta, ou o usuário).
fn display_name() -> String {
    use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameDisplay};
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    let ok = unsafe { GetUserNameExW(NameDisplay, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len) } != 0;
    let name = if ok { String::from_utf16_lossy(&buf[..len as usize]).trim().to_string() } else { String::new() };
    if name.is_empty() { std::env::var("USERNAME").unwrap_or_default() } else { name }
}

fn greeting(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Bom dia",
        12..=17 => "Boa tarde",
        _ => "Boa noite",
    }
}

/// "hoje", "amanhã" ou o dia da semana, com o horário.
fn event_when(day: NaiveDate, when: &str, today: NaiveDate) -> String {
    let days = (day - today).num_days();
    let label = match days {
        0 => "Hoje".to_string(),
        1 => "Amanhã".to_string(),
        2..=6 => fmt::weekday_name(day),
        _ => fmt::long_date(day),
    };
    format!("{label} · {when}")
}

fn event_data(e: &ventude_core::store::Event, today: NaiveDate) -> EventData {
    EventData { title: e.title.as_str().into(), when: event_when(e.day, &e.when(), today).into(), today: e.day == today, iso: e.day.to_string().into() }
}

/// Capa do álbum (PNG/JPEG) reduzida para 160 px.
fn decode_art(bytes: &[u8]) -> Option<Image> {
    let img = image::load_from_memory(bytes).ok()?.thumbnail(160, 160).to_rgba8();
    let (w, h) = img.dimensions();
    Some(Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h)))
}

fn deg(v: f64) -> String {
    format!("{v:.0}°")
}

/// Nome curto do dia na previsão: Hoje, Amanhã ou "Seg".
fn day_name(date: &str, today: NaiveDate) -> String {
    let Ok(day) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else { return String::new() };
    match (day - today).num_days() {
        0 => "Hoje".into(),
        1 => "Amanhã".into(),
        _ => fmt::capitalize(fmt::WEEKDAYS_SHORT[day.weekday().num_days_from_monday() as usize]),
    }
}

fn percent(v: Option<f64>) -> String {
    v.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "—".into())
}

impl App {
    fn ui(&self) -> Option<Island> {
        self.ui.upgrade()
    }

    fn apply_settings(&self) {
        let Some(ui) = self.ui() else { return };
        let s = &self.settings;
        ui.set_show_date(s.pill_date);
        ui.set_hover_open(s.hover_open);
        ui.set_hover_delay(s.hover_delay_ms.max(0));
        ui.set_collapse_delay(s.collapse_delay_ms.max(0));
        if test_dir().is_some() {
            // No teste a janela fica fora da tela e o Windows avisa "o mouse saiu" na hora.
            ui.set_collapse_delay(3_600_000);
        }
        ui.set_anim(s.animation_ms().max(1));
        ui.set_pill_weather(s.pill_weather);
        ui.set_shell_on(s.replace_taskbar);
        ui.set_tabs(model(self.tab_groups()));
    }

    /// As abas: páginas irmãs dividem uma aba (Sistema + Áudio, Estante + Atalhos, Agenda +
    /// Tarefas, Mercado + Notícias). Só entram as páginas ligadas em Ajustes > Abas.
    fn tab_groups(&self) -> Vec<TabData> {
        TAB_GROUPS
            .iter()
            .filter_map(|group| {
                let members: Vec<&(&str, &str, &str)> = group.iter().filter_map(|k| PAGES.iter().find(|(key, _, _)| key == k)).filter(|(key, _, _)| self.settings.module_enabled(key)).collect();
                let first = members.first()?;
                let current = self.tab_memory.get(first.0).filter(|k| members.iter().any(|(key, _, _)| *key == k.as_str())).cloned().unwrap_or_else(|| first.0.to_string());
                Some(TabData {
                    icon: first.2.into(),
                    keys: model(members.iter().map(|(k, _, _)| SharedString::from(*k)).collect()),
                    labels: model(members.iter().map(|(_, l, _)| SharedString::from(*l)).collect()),
                    current: current.into(),
                })
            })
            .collect()
    }

    /// Ctrl + 1..9: a aba de mesmo número (a página que estava aberta nela).
    fn tab_key(&mut self, text: &str) -> bool {
        match text {
            // Ctrl + K: a barra de comandos (a busca do Lançador entende t:, a:, timer, pomodoro...)
            "k" => {
                if let Some(ui) = self.ui() {
                    ui.invoke_close_panel();
                }
                launcher::later(Duration::from_millis(120), |app| app.open_launcher("", ""));
                return true;
            }
            "," => {
                self.open_settings();
                return true;
            }
            _ => {}
        }
        let Some(n) = text.chars().next().and_then(|c| c.to_digit(10)).filter(|n| (1..=9).contains(n)) else { return false };
        let Some(group) = self.tab_groups().into_iter().nth(n as usize - 1) else { return true };
        if let Some(ui) = self.ui() {
            let key = group.current.to_string();
            if ui.get_tab().as_str() != key {
                ui.set_tab(key.as_str().into());
                self.tab_changed(&key);
            }
        }
        true
    }

    /// Hora e data da pílula (a cada segundo; só redesenha quando muda), posição da música e
    /// fim do aviso.
    fn tick(&mut self) {
        self.echo_tick();
        let Some(ui) = self.ui() else { return };
        let now = Local::now();
        let time = fmt::clock(now.hour(), now.minute(), self.settings.clock_24h);
        if ui.get_time() != time.as_str() {
            ui.set_time(time.into());
            let wd = now.weekday().num_days_from_monday() as usize;
            ui.set_date(format!("{} {}", fmt::WEEKDAYS_SHORT[wd], now.day()).into());
            ui.set_greeting(format!("{}, {}", greeting(now.hour()), apps::first_name(&display_name())).into());
            ui.set_long_date(format!("{}, {}", fmt::weekday_name(now.date_naive()), fmt::long_date(now.date_naive())).into());
        }
        if self.media_state.as_ref().is_some_and(MediaState::is_playing) && ui.get_expanded() {
            self.sync_media();
        }
        if self.toast_until.is_some_and(|t| Instant::now() >= t) {
            self.toast_until = None;
            ui.set_toast(SharedString::new());
        }
        self.countdown_tick();
        self.lock_check_idle();
        if self.caffeine_until.is_some_and(|t| Instant::now() >= t) {
            self.caffeine_until = None;
            if self.caffeine {
                self.toggle_caffeine();
                self.show_toast("coffee", "Cafeína acabou");
            }
        }
        self.launcher_tick();
    }

    fn countdown_tick(&mut self) {
        let now = Instant::now();
        if let Some(done) = self.countdown.tick(now) {
            let (title, text) = ventude_core::timer::finished_text(&done, self.countdown.pomodoro);
            self.toast_for("clock", &format!("{title} · {text}"), Duration::from_secs(8));
            self.notify(&title, &text);
        }
        let Some(ui) = self.ui() else { return };
        match self.countdown.state.as_ref() {
            Some(state) => {
                let text = format!("{} {}", state.label, ventude_core::timer::countdown(state.left(now)));
                if ui.get_countdown() != text.as_str() {
                    ui.set_countdown(text.into());
                }
                ui.set_countdown_paused(!state.running());
            }
            None if !ui.get_countdown().is_empty() => ui.set_countdown(SharedString::new()),
            None => {}
        }
    }

    fn show_toast(&mut self, icon: &str, text: &str) {
        self.record_notice(text, "", ventude_core::notices::kind_for_icon(icon), icon);
        if self.settings.island_toasts {
            self.toast_for(icon, text, TOAST_FOR);
        }
    }

    fn toast_for(&mut self, icon: &str, text: &str, duration: Duration) {
        self.record_notice(text, "", ventude_core::notices::kind_for_icon(icon), icon);
        // Silêncio (Controles): só o essencial aparece.
        if self.settings.quiet_mode && matches!(icon, "music" | "volume" | "gauge" | "cpu" | "calendar" | "spark") {
            return;
        }
        let Some(ui) = self.ui() else { return };
        ui.set_toast_icon(icon.into());
        ui.set_toast(text.into());
        self.toast_until = Some(Instant::now() + duration);
    }

    // ---------- canal local, atalho, bandeja e tela cheia ----------

    fn on_ipc(&mut self, payload: Vec<u8>) {
        match ipc::parse(&payload, &mut self.ipc_recent, Instant::now()) {
            ipc::Message::Show => {
                self.set_user_hidden(false);
                self.open_pinned();
            }
            ipc::Message::Toast { title, text, icon, seconds } => {
                let line = if text.is_empty() { title } else { format!("{title} · {text}") };
                self.toast_for(&icon, &line, Duration::from_secs_f64(seconds));
            }
            ipc::Message::Rejected(why) => log::info!("canal local: mensagem recusada ({why})"),
        }
    }

    fn on_host(&mut self, event: HostEvent) {
        match event {
            HostEvent::Hotkey if self.settings.hotkey_command => self.toggle_launcher(),
            HostEvent::Hotkey | HostEvent::TrayOpen => {
                if self.ui().is_some_and(|u| u.get_expanded()) {
                    if let Some(ui) = self.ui() {
                        ui.invoke_close_panel();
                    }
                } else {
                    self.set_user_hidden(false);
                    self.open_pinned();
                }
            }
            HostEvent::TrayMenu(x, y) => self.show_menu(x, y),
        }
    }

    /// Abre o painel e pega o teclado (Esc fecha; clicar fora também).
    fn open_pinned(&mut self) {
        let Some(ui) = self.ui() else { return };
        self.auto_hidden = false;
        let _ = ui.show();
        ventude_surface::set_activatable(ui.window(), true);
        activate(ui.window());
        ui.invoke_open_pinned();
    }

    fn on_island_active(&mut self, active: bool) {
        let Some(ui) = self.ui() else { return };
        if !active && ui.get_pinned() {
            ui.invoke_close_panel();
        }
    }

    fn on_closed(&mut self) {
        if let Some(ui) = self.ui() {
            ventude_surface::set_activatable(ui.window(), false);
            ui.set_controls(false);
        }
        self.dock_controls_state(false);
        self.sync_hw_mode();
        self.audio(audio::Command::Watch(false));
    }

    fn set_user_hidden(&mut self, hidden: bool) {
        self.user_hidden = hidden;
        self.auto_hidden = false;
        if let Some(ui) = self.ui() {
            let _ = if hidden { ui.hide() } else { ui.show() };
        }
        self.sync_echoes();
    }

    /// Jogo, vídeo ou F11 na frente: a ilha sai do caminho e volta quando a tela cheia acaba.
    fn check_fullscreen(&mut self) {
        let Some(ui) = self.ui() else { return };
        if self.user_hidden || test_dir().is_some() {
            return;
        }
        let covered = !ui.get_expanded() && ventude_win::window::fullscreen_app_over(ventude_surface::hwnd_of(ui.window()));
        if covered && self.settings.hide_fullscreen {
            if !self.auto_hidden {
                self.auto_hidden = true;
                let _ = ui.hide();
            }
        } else if self.auto_hidden {
            self.auto_hidden = false;
            let _ = ui.show();
        }
    }

    fn update_tray(&mut self) {
        let Some(host) = self.host.as_ref() else { return };
        let summary = self.limits.summary(&self.settings);
        let tip = if summary.is_empty() { "Ventude".to_string() } else { format!("Ventude\n{summary}") };
        if tip != self.tray_tip {
            host.set_tray(&tip);
            self.tray_tip = tip;
        }
    }

    fn show_menu(&mut self, x: i32, y: i32) {
        let item = |key: &str, label: &str, icon: &str| MenuItem { key: key.into(), label: label.into(), icon: icon.into(), danger: false, separator: false };
        let hidden = self.user_hidden;
        let items = vec![
            item("open", "Abrir o painel", "home"),
            item("launcher", "Abrir o Lançador", "search"),
            item("refresh", "Atualizar os limites", "refresh"),
            item("hide", if hidden { "Mostrar a ilha" } else { "Ocultar a ilha" }, if hidden { "eye" } else { "eye-off" }),
            item("settings", "Ajustes", "settings"),
            MenuItem { separator: true, ..Default::default() },
            MenuItem { key: "quit".into(), label: "Sair do Ventude".into(), icon: "power".into(), danger: true, separator: false },
        ];
        let summary = self.limits.summary(&self.settings);
        self.menu_ctx = MenuCtx::Tray;
        self.show_popup(items, &summary, x, y, true);
    }

    /// O nosso menu (no lugar do menu cinza do Windows), acima (`above`) ou abaixo do ponto.
    fn show_popup(&mut self, items: Vec<MenuItem>, header: &str, x: i32, y: i32, above: bool) {
        if self.menu.is_none() {
            match TrayMenu::new() {
                Ok(menu) => {
                    menu.on_activated(|key| with_app(move |app| app.menu_action(&key)));
                    ventude_surface::set_activatable(menu.window(), true);
                    ventude_surface::on_active_changed(menu.window(), |active| {
                        if !active {
                            with_app(move |app| {
                                if let Some(m) = app.menu.as_ref() {
                                    let _ = m.hide();
                                }
                                // Clicou fora do menu e do Lançador: o Lançador fecha também.
                                launcher::later(Duration::from_millis(60), move |app| {
                                    let launcher_active = app.launcher.window().is_some_and(ventude_surface::is_active);
                                    if app.launcher.visible() && !launcher_active && test_dir().is_none() {
                                        app.dismiss_launcher();
                                    }
                                });
                            })
                        }
                    });
                    self.menu = Some(menu);
                }
                Err(e) => {
                    log::warn!("menu da bandeja: {e}");
                    return;
                }
            }
        }
        let Some(menu) = self.menu.as_ref() else { return };
        menu.set_items(model(items));
        menu.set_header(header.into());
        // Acima do cursor (bandeja) ou abaixo (botão direito), encostado na área útil do monitor.
        let monitors = ventude_surface::monitors();
        let monitor = monitors
            .iter()
            .find(|m| x >= m.rect.0 && x < m.rect.0 + m.rect.2 && y >= m.rect.1 && y < m.rect.1 + m.rect.3)
            .or(monitors.first())
            .copied();
        let scale = monitor.map(|m| m.scale).unwrap_or(1.0);
        let _ = menu.show();
        let height = menu.get_wanted_height();
        let (w, h) = ((MENU_WIDTH * scale) as i32, (height.max(80.0) * scale) as i32);
        let (mut left, mut top) = if above {
            (x - w + (10.0 * scale) as i32, y - h + (10.0 * scale) as i32)
        } else {
            (x - (10.0 * scale) as i32, y - (10.0 * scale) as i32)
        };
        if let Some(m) = monitor {
            let (wx, wy, ww, wh) = m.work;
            left = left.clamp(wx, (wx + ww - w).max(wx));
            top = top.clamp(wy, (wy + wh - h).max(wy));
        }
        if test_dir().is_some() {
            (left, top) = (-32000, 0);
        }
        ventude_surface::place(menu.window(), left, top, MENU_WIDTH, height.max(80.0));
        activate(menu.window());
    }

    fn menu_action(&mut self, key: &str) {
        if let Some(m) = self.menu.as_ref() {
            let _ = m.hide();
        }
        match std::mem::replace(&mut self.menu_ctx, MenuCtx::Tray) {
            MenuCtx::Launcher { kind, target, label } => {
                self.launcher_menu_action(key, kind, target, label);
                return;
            }
            MenuCtx::Dock { index, key: item } => {
                self.dock_menu_action(key, index, &item);
                return;
            }
            MenuCtx::Page { page, id } => {
                self.page_menu_action(key, &page, id);
                return;
            }
            MenuCtx::Power => {
                let msg = self.request_power(key);
                if !msg.is_empty() {
                    self.show_toast("power", &msg);
                }
                return;
            }
            MenuCtx::Tray => {}
        }
        match key {
            "launcher" => self.open_launcher("", ""),
            "settings" => self.open_settings(),
            "open" => {
                self.set_user_hidden(false);
                self.open_pinned();
            }
            "refresh" => self.refresh_limits(),
            "hide" => {
                let hidden = !self.user_hidden;
                self.set_user_hidden(hidden);
            }
            "quit" => {
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    }

    // ---------- agenda e tarefas ----------

    fn load_panel(&self) {
        let (Some(ui), Some(store)) = (self.ui(), self.store.as_ref()) else { return };
        let today = Local::now().date_naive();
        let monday = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
        let mut busy: HashMap<(i32, u32), Vec<u32>> = HashMap::new();
        let week: Vec<DayData> = (0..7)
            .map(|i| {
                let day = monday + chrono::Duration::days(i);
                let days = busy.entry((day.year(), day.month())).or_insert_with(|| store.days_with_events(day.year(), day.month()).unwrap_or_default());
                DayData { letter: fmt::WEEKDAYS_LETTER[i as usize].into(), day: day.day() as i32, today: day == today, busy: days.contains(&day.day()), iso: day.to_string().into() }
            })
            .collect();
        ui.set_week(model(week));

        match store.next_event(None).ok().flatten() {
            Some(e) => {
                ui.set_next_event(event_data(&e, today));
                ui.set_has_event(true);
            }
            None => ui.set_has_event(false),
        }
        let agenda: Vec<EventData> = store
            .upcoming_events(Some(today), 30)
            .unwrap_or_default()
            .iter()
            .filter(|e| e.day > today || e.end.or(e.start).is_none_or(|t| t >= Local::now().time()))
            .take(3)
            .map(|e| event_data(e, today))
            .collect();
        ui.set_agenda(model(agenda));
        self.sync_calendar();

        let mut items = Vec::new();
        for list in store.lists().unwrap_or_default() {
            items.extend(store.items(list.id).unwrap_or_default());
        }
        items.sort_by_key(|i| (i.done, i.list_id, i.position));
        let pending = items.iter().filter(|i| !i.done).count();
        let tasks: Vec<TaskData> = items.iter().map(|i| TaskData { id: i.id as i32, text: i.text.as_str().into(), done: i.done }).collect();
        ui.set_tasks(model(tasks));
        ui.set_pending(pending as i32);
    }

    /// O mês aberto (6 semanas, de segunda a domingo) e os compromissos do dia escolhido.
    fn sync_calendar(&self) {
        let (Some(ui), Some(store)) = (self.ui(), self.store.as_ref()) else { return };
        let today = Local::now().date_naive();
        let selected = self.cal_day.unwrap_or(today);
        let month = self.cal_month.unwrap_or(selected);
        let mut busy: HashMap<(i32, u32), Vec<u32>> = HashMap::new();
        let cells: Vec<CalDay> = fmt::month_grid(month)
            .into_iter()
            .map(|day| {
                let key = (day.year(), day.month());
                let days = busy.entry(key).or_insert_with(|| store.days_with_events(key.0, key.1).unwrap_or_default());
                CalDay {
                    iso: day.to_string().into(),
                    day: day.day() as i32,
                    in_month: key == (month.year(), month.month()),
                    today: day == today,
                    selected: day == selected,
                    busy: days.contains(&day.day()),
                }
            })
            .collect();
        ui.set_cal_title(fmt::month_title(month.year(), month.month()).into());
        ui.set_cal_days(model(cells));
        let near = match (selected - today).num_days() {
            0 => "Hoje · ".to_string(),
            1 => "Amanhã · ".to_string(),
            -1 => "Ontem · ".to_string(),
            _ => String::new(),
        };
        ui.set_cal_day_title(fmt::weekday_name(selected).into());
        ui.set_cal_day_detail(format!("{near}{} de {}", fmt::long_date(selected), selected.year()).into());
        let events = store.events_on(selected).unwrap_or_default();
        ui.set_cal_events(model(events.iter().map(|e| CalEvent { id: e.id as i32, title: e.title.as_str().into(), when: e.when().into() }).collect()));
    }

    fn calendar(&mut self, command: &str) {
        let today = Local::now().date_naive();
        let month = self.cal_month.or(self.cal_day).unwrap_or(today);
        match command {
            "prev" => self.cal_month = month.checked_sub_months(chrono::Months::new(1)),
            "next" => self.cal_month = month.checked_add_months(chrono::Months::new(1)),
            "today" => (self.cal_month, self.cal_day) = (None, None),
            _ => {
                if let Some(day) = command.strip_prefix("day:").and_then(|d| d.parse().ok()) {
                    (self.cal_month, self.cal_day) = (Some(day), Some(day));
                }
            }
        }
        self.sync_calendar();
    }

    /// Cria no dia aberto do calendário; devolve o problema para mostrar ("" = criado).
    fn add_calendar_event(&mut self, title: &str, time: &str) -> String {
        if title.trim().is_empty() {
            return String::new();
        }
        let Ok((start, end)) = command::parse_times(time) else {
            return "Horário inválido. Use 14h, 14:30 ou 9-10.".into();
        };
        let day = self.cal_day.unwrap_or_else(|| Local::now().date_naive());
        let saved = self.store.as_ref().map(|s| s.add_event(title, day, start, end));
        self.load_panel();
        match saved {
            Some(Ok(_)) => String::new(),
            _ => "Não deu para salvar o compromisso.".into(),
        }
    }

    /// Teste: o Início com dados fictícios (nada da máquina).
    fn demo_home(&mut self, music: bool) {
        let Some(ui) = self.ui() else { return };
        // abrir a ilha recarrega os dados do banco: repõe os fictícios
        launcher::later(Duration::from_millis(300), move |app| app.demo_home(music));
        ui.set_greeting("Boa tarde, Ana".into());
        ui.set_has_event(true);
        ui.set_next_event(EventData { title: "Dentista".into(), when: "Amanhã · 14:00".into(), ..Default::default() });
        let ias = [("Claude", "Sessão de 5h", 38.0, "claude"), ("Gemini", "Pro", 24.0, "antigravity"), ("Grok", "Semana", 72.0, "grok"), ("Cursor", "Plano", 93.0, "cursor")];
        let limits: Vec<LimitData> = ias
            .iter()
            .map(|(name, label, used, key)| LimitData {
                name: (*name).into(),
                label: (*label).into(),
                used: *used,
                known: true,
                detail: SharedString::new(),
                color: provider_color(key),
                first: true,
            })
            .collect();
        ui.set_home_limits(model(limits));
        let tasks = ["Responder e-mails", "Revisar o projeto", "Comprar café", "Pagar a conta de luz", "Ligar para o banco"];
        ui.set_tasks(model(tasks.iter().enumerate().map(|(i, t)| TaskData { id: -(i as i32) - 1, text: (*t).into(), done: false }).collect()));
        ui.set_pending(5);
        if music {
            ui.set_media(MediaData {
                has: true,
                title: "Música de exemplo".into(),
                artist: "Artista · Álbum".into(),
                lyric: "♪ um verso de exemplo".into(),
                playing: true,
                progress: 0.4,
                elapsed: "1:36".into(),
                total: "4:03".into(),
                can_seek: true,
                can_prev: true,
                can_next: true,
                ..Default::default()
            });
        }
    }

    fn toggle_task(&self, id: i32) {
        let Some(store) = self.store.as_ref() else { return };
        let done = self.ui().and_then(|ui| {
            ui.get_tasks().iter().find(|t| t.id == id).map(|t| t.done)
        });
        if let Some(done) = done {
            let _ = store.set_done(id as i64, !done);
            self.load_panel();
        }
    }

    // ---------- limites das IAs ----------

    fn run_jobs(jobs: Vec<Job>) {
        for job in jobs {
            std::thread::spawn(move || {
                let report = job.run(&ventude_limits::Net);
                on_ui(move |app| app.on_report(report));
            });
        }
    }

    fn handle_events(&mut self, events: Vec<Event>) {
        let mut changed = false;
        for event in events {
            match event {
                Event::Changed(_) => changed = true,
                Event::Alert { title, message, .. } => {
                    log::info!("{title}: {message}");
                    self.show_toast("gauge", &format!("{title} · {message}"));
                }
            }
        }
        if changed {
            self.sync_limits();
        }
    }

    fn limits_tick(&mut self) {
        let (events, jobs) = self.limits.tick(&self.settings, self.store.as_ref());
        self.handle_events(events);
        Self::run_jobs(jobs);
    }

    fn refresh_limits(&mut self) {
        self.limits_status = "Atualizando…".into();
        let (events, jobs) = self.limits.refresh_all(&self.settings, self.store.as_ref());
        self.handle_events(events);
        if jobs.is_empty() {
            self.limits_status.clear();
        }
        Self::run_jobs(jobs);
        self.sync_limits();
    }

    fn on_report(&mut self, report: Report) {
        let events = self.limits.apply(report, &self.settings, self.store.as_ref());
        self.limits_status.clear();
        self.handle_events(events);
        self.sync_limits();
    }

    fn sync_limits(&mut self) {
        self.update_tray();
        let Some(ui) = self.ui() else { return };
        let now = ventude_limits::model::now();
        let mut rings = Vec::new();
        let mut rows = Vec::new();
        let mut newest = 0.0f64;
        let mut messages = Vec::new();
        let reports = self.limits.visible_reports(&self.settings);
        for report in &reports {
            let provider = report.provider.as_str();
            if !report.has_data() {
                if !report.message.is_empty() && report.state != "loading" {
                    messages.push(format!("{}: {}", report.name(), report.message));
                }
                continue;
            }
            newest = newest.max(report.fetched_at);
            let color = provider_color(provider);
            let pinned = self.settings.pinned_limit(provider);
            if self.settings.pill_rings
                && self.settings.ring_enabled(provider)
                && let Some(w) = report.headline(now, &pinned)
            {
                rings.push(RingData { key: provider.into(), used: w.used_at(now).unwrap_or(0.0) as f32, color, known: true });
            }
            let mut windows: Vec<&Window> = report.windows.iter().collect();
            if let Some(head) = report.headline(now, &pinned) {
                windows.sort_by_key(|w| w.key != head.key); // a janela do anel primeiro
            }
            let stale = report.state == "stale" && !report.message.is_empty();
            let name = if report.plan.is_empty() { report.name().to_string() } else { format!("{} · {}", report.name(), report.plan) };
            for (i, w) in windows.into_iter().enumerate() {
                let used = w.used_at(now);
                let mut detail = fmt::resets_text(w.resets_at, now);
                if i == 0 && stale {
                    detail = if detail.is_empty() { report.message.clone() } else { format!("{detail} · {}", report.message) };
                }
                rows.push(LimitData {
                    name: name.as_str().into(),
                    label: w.label.as_str().into(),
                    used: used.unwrap_or(0.0) as f32,
                    known: used.is_some(),
                    detail: detail.into(),
                    color,
                    first: i == 0,
                });
            }
        }
        ui.set_rings(model(rings));
        // No Início cabe só o nome da IA (sem o plano).
        let home: Vec<LimitData> = rows
            .iter()
            .filter(|r| r.first)
            .take(6)
            .map(|r| LimitData { name: r.name.split(" · ").next().unwrap_or_default().into(), ..r.clone() })
            .collect();
        ui.set_home_limits(model(home));
        ui.set_limits(model(rows));
        let busy = reports.iter().any(|r| self.limits.busy(&r.provider));
        let status = if !self.limits_status.is_empty() {
            self.limits_status.clone()
        } else if busy && newest == 0.0 {
            "Atualizando…".into()
        } else if reports.is_empty() {
            "Nenhuma IA ligada (Ajustes → IAs).".into()
        } else if newest > 0.0 {
            format!("Atualizado {}", fmt::ago(Some(newest), now))
        } else if !messages.is_empty() {
            messages.join(" · ")
        } else {
            "Lendo os limites…".into()
        };
        ui.set_limits_status(SharedString::from(status));
    }

    // ---------- mídia ----------

    fn on_media(&mut self, state: Option<MediaState>, art: Option<Vec<u8>>) {
        if let Some(bytes) = art {
            self.art = if bytes.is_empty() { None } else { decode_art(&bytes) };
        }
        let new_track = match (&state, &self.media_state) {
            (Some(s), Some(old)) => s.track_key() != old.track_key(),
            (Some(_), None) => true,
            _ => false,
        };
        let expanded = self.ui().is_some_and(|u| u.get_expanded());
        if new_track && self.settings.toast_music && !expanded
            && let Some(s) = state.as_ref().filter(|s| s.is_playing()) {
                let text = if s.artist.is_empty() { s.title.clone() } else { format!("{} · {}", s.title, s.artist) };
                self.show_toast("music", &text);
            }
        self.media_state = state;
        if new_track || self.media_state.is_none() {
            self.lyrics_for_track();
        }
        self.sync_media();
    }

    /// Letra da faixa nova: do cache na hora, ou da internet numa thread.
    pub fn lyrics_for_track(&mut self) {
        self.lyrics = None;
        let Some(s) = self.media_state.as_ref() else { return };
        if !self.settings.lyrics_enabled || s.title.is_empty() {
            return;
        }
        let (title, artist, album, duration) = (s.title.clone(), s.artist.clone(), s.album.clone(), s.duration_s);
        let key = ventude_services::lyrics::cache_key(&title, &artist);
        self.lyrics_key = key.clone();
        if let Some(store) = self.store.as_ref()
            && let Some(known) = ventude_services::lyrics::cached(store, &title, &artist)
        {
            self.lyrics = known;
            return;
        }
        if test_dir().is_some() || !self.lyrics_pending.insert(key.clone()) {
            return;
        }
        std::thread::spawn(move || {
            let http = ventude_limits::Net;
            let result = ventude_services::lyrics::fetch(&http, &title, &artist, &album, duration);
            if let Ok(found) = &result
                && let Ok(store) = Store::open_default()
            {
                ventude_services::lyrics::remember(&store, &title, &artist, found.as_ref().map(|(_, data)| data));
            }
            on_ui(move |app| {
                app.lyrics_pending.remove(&key);
                if app.lyrics_key == key {
                    app.lyrics = result.ok().flatten().map(|(l, _)| l);
                    app.sync_media();
                }
            });
        });
    }

    /// Central de Energia: bloquear, suspender, hibernar, reiniciar, desligar, sair (e "atualizar
    /// e…" quando o Windows tem atualização esperando). A cortina, com contagem e Cancelar, confirma.
    fn power_menu(&mut self) {
        let mut items: Vec<MenuItem> = Vec::new();
        let mut last_destructive = false;
        for a in ventude_win::power::available(self.power_pending) {
            if a.destructive && !last_destructive && !items.is_empty() {
                items.push(MenuItem { separator: true, ..Default::default() });
            }
            last_destructive = a.destructive;
            items.push(MenuItem { key: a.key.into(), label: a.title.into(), icon: a.icon.into(), danger: a.destructive, separator: false });
        }
        self.menu_ctx = MenuCtx::Power;
        let (x, y) = ventude_win::taskbar::cursor_pos();
        if let Some(ui) = self.ui() {
            ui.set_pinned(true);
        }
        let header = if self.power_pending { "Energia · atualização esperando" } else { "Energia" };
        self.show_popup(items, header, x, y, false);
    }

    /// Roda na pílula: volume em passos de 2%, com a barra dentro da pílula por 1,2 s.
    fn pill_wheel(&mut self, step: i32) {
        if step == 0 {
            return;
        }
        // Shift + roda: faixa anterior / próxima
        if ventude_win::dwm::shift_down() {
            let command = if step > 0 { "previous" } else { "next" };
            if test_dir().is_some() {
                test_action(&format!("musica {command}"));
            } else {
                self.media_command(command);
            }
            return;
        }
        if test_dir().is_some() {
            test_action(&format!("volume {}", if step > 0 { "+" } else { "-" }));
        } else {
            self.audio(audio::Command::Step(step));
        }
        if let Some(ui) = self.ui() {
            ui.set_volume_flash(true);
        }
        self.volume_flash_seq += 1;
        let seq = self.volume_flash_seq;
        launcher::later(Duration::from_millis(1200), move |app| {
            if app.volume_flash_seq == seq
                && let Some(ui) = app.ui()
            {
                ui.set_volume_flash(false);
            }
        });
    }

    /// Microfone e câmera em uso (registro do Windows), a cada 2 s.
    fn privacy_tick(&mut self) {
        let Some(ui) = self.ui() else { return };
        let state = if self.settings.pill_privacy { ventude_win::privacy::read() } else { Default::default() };
        let (mic, cam) = (!state.mic.is_empty(), !state.cam.is_empty());
        let (was_mic, was_cam) = (ui.get_mic_live(), ui.get_cam_live());
        if was_mic != mic || was_cam != cam {
            ui.set_mic_live(mic);
            ui.set_cam_live(cam);
            // Avisa uma vez quando alguém começa a usar.
            if cam && !was_cam {
                self.show_toast("camera", &state.text(true));
            } else if mic && !was_mic {
                self.show_toast("mic", &state.text(false));
            }
        }
    }

    fn lyric_tick(&mut self) {
        let Some(ui) = self.ui() else { return };
        let (Some(s), Some(lyrics)) = (self.media_state.as_ref(), self.lyrics.as_ref()) else { return };
        if !ui.get_expanded() || !s.is_playing() || !lyrics.synced() || !self.settings.lyrics_enabled {
            return;
        }
        if ui.get_media().lyric.as_str() != lyrics.line_at(s.position_at(Instant::now())) {
            self.sync_media();
        }
    }

    pub fn sync_media(&self) {
        let Some(ui) = self.ui() else { return };
        let data = match &self.media_state {
            None => MediaData::default(),
            Some(s) => {
                let pos = s.position_at(Instant::now());
                MediaData {
                    has: true,
                    title: s.title.as_str().into(),
                    artist: s.artist.as_str().into(),
                    lyric: self.lyrics.as_ref().filter(|_| self.settings.lyrics_enabled).map(|l| l.line_at(pos)).unwrap_or_default().into(),
                    playing: s.is_playing(),
                    progress: if s.duration_s > 0.0 { (pos / s.duration_s) as f32 } else { 0.0 },
                    elapsed: media::format_time(pos).into(),
                    total: if s.duration_s > 0.0 { media::format_time(s.duration_s).into() } else { SharedString::new() },
                    art: self.art.clone().unwrap_or_default(),
                    has_art: self.art.is_some(),
                    can_seek: s.can_seek && s.duration_s > 0.0,
                    can_prev: s.can_previous,
                    can_next: s.can_next,
                }
            }
        };
        ui.set_media(data);
    }

    fn media_command(&self, command: &str) {
        let Some(m) = self.media.as_ref() else { return };
        m.command(match command {
            "next" => media::Command::Next,
            "previous" => media::Command::Previous,
            _ => media::Command::PlayPause,
        });
    }

    fn seek(&self, fraction: f32) {
        if let (Some(m), Some(s)) = (self.media.as_ref(), self.media_state.as_ref()) {
            m.command(media::Command::Seek(fraction as f64 * s.duration_s));
        }
    }

    // ---------- clima ----------

    fn weather_wanted(&self) -> bool {
        self.settings.module_enabled("weather") || self.settings.pill_weather
    }

    fn refresh_weather(&mut self, force: bool) {
        if self.weather_busy || !self.weather_wanted() {
            return;
        }
        let place = weather::Place::from_json(&self.settings.weather_city_json).or_else(|| self.located.clone());
        let locate = place.is_none() && self.settings.weather_auto_locate;
        if place.is_none() && !locate {
            return;
        }
        self.weather_busy = true;
        std::thread::spawn(move || {
            let http = ventude_limits::Net;
            let store = Store::open_default().ok();
            let located = if locate { weather::locate(&http) } else { None };
            let result = match located.clone().or(place) {
                Some(p) => weather::forecast(&http, store.as_ref(), &p, force),
                None => Err("Não deu para descobrir a cidade".into()),
            };
            on_ui(move |app| {
                app.weather_busy = false;
                if located.is_some() {
                    app.located = located;
                }
                match result {
                    Ok(f) => {
                        app.forecast = Some(f);
                        app.sync_weather();
                    }
                    Err(e) => log::info!("clima: {e}"),
                }
            });
        });
    }

    fn sync_weather(&self) {
        let (Some(ui), Some(f)) = (self.ui(), self.forecast.as_ref()) else { return };
        let rain = f.rain_soon_now().map(|r| format!("Chuva provável ({r}%) na próxima hora")).unwrap_or_default();
        ui.set_weather(WeatherData {
            has: true,
            place: f.place.as_str().into(),
            city: f.place.split(',').next().unwrap_or_default().trim().into(),
            temp: deg(f.temp).into(),
            icon: f.icon().into(),
            description: f.description().into(),
            details: format!("Sensação {} · Umidade {}% · Vento {:.0} km/h", deg(f.feels), f.humidity, f.wind).into(),
            rain: rain.into(),
        });
        let today = Local::now().date_naive();
        let days: Vec<DayWeather> = f
            .days
            .iter()
            .take(7)
            .map(|d| DayWeather {
                name: day_name(&d.date, today).into(),
                icon: weather::icon_for(d.code, true).into(),
                max: deg(d.max).into(),
                min: deg(d.min).into(),
                rain: if d.rain > 0 { format!("{}%", d.rain).into() } else { SharedString::new() },
            })
            .collect();
        ui.set_weather_days(model(days));
        let now = Local::now().format("%Y-%m-%dT%H:00").to_string();
        let hours: Vec<HourWeather> = f
            .hours
            .iter()
            .skip_while(|h| h.time < now)
            .take(10)
            .map(|h| HourWeather {
                time: h.time.get(11..16).unwrap_or("").into(),
                icon: weather::icon_for(h.code, h.is_day).into(),
                temp: deg(h.temp).into(),
                rain: if h.rain > 0 { format!("{}%", h.rain).into() } else { SharedString::new() },
            })
            .collect();
        ui.set_weather_hours(model(hours));
    }

    // ---------- hardware ----------

    fn wanted_hw_mode(&self) -> HwMode {
        let on_tab = self.ui().is_some_and(|u| u.get_expanded() && u.get_tab() == "hardware");
        if on_tab || !self.settings.pinned_metrics().is_empty() {
            HwMode::Live { detail: on_tab }
        } else if self.settings.hardware_alerts {
            HwMode::Alerts
        } else {
            HwMode::Off
        }
    }

    fn sync_hw_mode(&mut self) {
        let mode = self.wanted_hw_mode();
        if mode != self.hw_mode {
            self.hw_mode = mode;
            let _ = self.hw.send(mode);
        }
    }

    fn on_snapshot(&mut self, snap: Snapshot) {
        let now = ventude_core::store::now_ts();
        let alerts = self.monitor.push(snap, self.settings.hardware_alerts, now);
        for (_, title, text) in alerts {
            self.show_toast("thermo", &format!("{title} · {text}"));
        }
        self.sync_hardware();
    }

    fn sync_hardware(&self) {
        let Some(ui) = self.ui() else { return };
        let snap = self.monitor.last.as_ref();
        let parts = hardware::pill_parts(&self.settings.pinned_metrics(), snap, false);
        ui.set_pill_metrics(model(parts.into_iter().map(SharedString::from).collect()));
        let Some(s) = snap else { return };
        if !ui.get_expanded() || ui.get_tab() != "hardware" {
            return;
        }
        let history = |key: &str, scale: f64| -> ModelRc<f32> {
            let values: Vec<f32> = self.monitor.history.get(key).map(|h| h.iter().map(|v| (v * scale).min(100.0) as f32).collect()).unwrap_or_default();
            model(values)
        };
        let mut metrics = vec![
            MetricData {
                key: "cpu".into(),
                label: "Processador".into(),
                value: percent(s.cpu).into(),
                detail: format!("{} núcleos{}", s.cores, s.cpu_temp.map(|t| format!(" · {}", hardware::fmt_temp(Some(t)))).unwrap_or_default()).into(),
                pct: s.cpu.unwrap_or(0.0) as f32,
                icon: "cpu".into(),
                history: history("cpu", 1.0),
            },
            MetricData {
                key: "ram".into(),
                label: "Memória".into(),
                value: percent(s.ram_pct()).into(),
                detail: format!("{} de {}", hardware::fmt_gb(Some(s.ram_used), 1), hardware::fmt_gb(Some(s.ram_total), 0)).into(),
                pct: s.ram_pct().unwrap_or(0.0) as f32,
                icon: "memory".into(),
                history: history("ram", 1.0),
            },
        ];
        if !s.gpu.name.is_empty() || s.gpu.util.is_some() {
            let mut detail = Vec::new();
            if !s.gpu.name.is_empty() {
                detail.push(s.gpu.name.clone());
            }
            if let Some(t) = s.gpu.temp {
                detail.push(hardware::fmt_temp(Some(t)));
            }
            if let (Some(u), Some(t)) = (s.gpu.vram_used, s.gpu.vram_total) {
                detail.push(format!("{} / {}", hardware::fmt_gb(Some(u), 1), hardware::fmt_gb(Some(t), 0)));
            }
            metrics.push(MetricData {
                key: "gpu".into(),
                label: "Placa de vídeo".into(),
                value: percent(s.gpu.util).into(),
                detail: detail.join(" · ").into(),
                pct: s.gpu.util.unwrap_or(0.0) as f32,
                icon: "gpu".into(),
                history: history("gpu", 1.0),
            });
        }
        // Rede: o gráfico em escala de 10 MB/s.
        let net_scale = 100.0 / (10.0 * 1024.0 * 1024.0);
        metrics.push(MetricData {
            key: "net".into(),
            label: "Rede".into(),
            value: format!("↓ {}", hardware::fmt_rate(s.net_down)).into(),
            detail: format!("↑ {} · ping {}", hardware::fmt_rate(s.net_up), s.ping.map(|p| format!("{p:.0} ms")).unwrap_or_else(|| "—".into())).into(),
            pct: 0.0,
            icon: "arrow-down".into(),
            history: history("net_down", net_scale),
        });
        if s.disk_total > 0.0 {
            metrics.push(MetricData {
                key: "disk".into(),
                label: format!("Disco {}", s.disk_path.trim_end_matches('\\')).into(),
                value: percent(s.disk_pct()).into(),
                detail: format!("{} livres", hardware::fmt_gb(Some(s.disk_total - s.disk_used), 0)).into(),
                pct: s.disk_pct().unwrap_or(0.0) as f32,
                icon: "hard-drive".into(),
                history: model(Vec::new()),
            });
        }
        if let Some(b) = &s.battery {
            let detail = if b.charging {
                "Carregando".to_string()
            } else {
                b.minutes_left.map(|m| format!("{}h{:02} restantes", m / 60, m % 60)).unwrap_or_default()
            };
            metrics.push(MetricData {
                key: "battery".into(),
                label: "Bateria".into(),
                value: format!("{}%", b.percent).into(),
                detail: detail.into(),
                pct: 0.0,
                icon: "battery".into(),
                history: history("battery", 1.0),
            });
        }
        ui.set_metrics(model(metrics));
        let rows = |items: &[(String, f64)], ram: bool| -> ModelRc<RowData> {
            model(
                items
                    .iter()
                    .take(4)
                    .map(|(name, v)| RowData {
                        title: name.as_str().into(),
                        value: if ram { hardware::fmt_gb(Some(*v), 1).into() } else { format!("{v:.1}%").replace('.', ",").into() },
                        ..Default::default()
                    })
                    .collect(),
            )
        };
        ui.set_top_cpu(rows(&s.top_cpu, false));
        ui.set_top_ram(rows(&s.top_ram, true));
    }

    // ---------- som ----------

    fn on_audio(&mut self, state: AudioState) {
        let Some(ui) = self.ui() else { return };
        // Quem está sendo mexido agora fica com o valor da tela: a leitura pode vir atrasada.
        self.audio_hold.retain(|_, at| at.elapsed() < AUDIO_HOLD);
        if !self.audio_hold.contains_key(MASTER) {
            ui.set_master(state.master.unwrap_or(0.0));
            ui.set_master_muted(state.master_muted);
        }
        if !self.audio_hold.contains_key(MIC) {
            ui.set_mic(state.mic.unwrap_or(0.0));
            ui.set_mic_muted(state.mic_muted);
        }
        ui.set_has_master(state.master.is_some());
        ui.set_has_mic(state.mic.is_some());
        self.refresh_controls();
        let devices = |list: &[audio::Device]| -> ModelRc<DeviceData> {
            model(
                list.iter()
                    .map(|d| DeviceData {
                        id: d.id.as_str().into(),
                        name: audio::short_device_name(&d.name).into(),
                        icon: audio::kind_icon(d.kind()).into(),
                        default: d.default,
                    })
                    .collect(),
            )
        };
        ui.set_outputs(devices(&state.outputs));
        ui.set_inputs(devices(&state.inputs));
        let mut apps = Vec::new();
        for a in &state.sessions {
            let (key, icon) = self.launcher.image("app", &a.path);
            apps.push((
                key,
                AppVolume {
                    key: a.key.as_str().into(),
                    name: a.name.as_str().into(),
                    level: a.level,
                    muted: a.muted,
                    active: a.active,
                    system: a.system,
                    has_icon: icon.is_some(),
                    icon: icon.unwrap_or_default(),
                },
            ));
        }
        self.app_icons = apps.iter().map(|(icon, a)| (a.key.to_string(), icon.clone())).collect();
        let hold = &self.audio_hold;
        merge_apps(&self.apps_model, apps.into_iter().map(|(_, a)| a).collect(), |key| hold.contains_key(key));
    }

    /// O ícone de um app do mixer chegou.
    pub fn mixer_icon(&mut self, icon: &str, image: &Image) {
        for row in 0..self.apps_model.row_count() {
            if let Some(mut app) = self.apps_model.row_data(row)
                && self.app_icons.get(app.key.as_str()).is_some_and(|k| k == icon)
            {
                app.icon = image.clone();
                app.has_icon = true;
                self.apps_model.set_row_data(row, app);
            }
        }
    }

    /// Volume ou mudo pela tela: mostra na hora e manda para o Windows.
    fn change_volume(&mut self, key: &str, level: Option<f32>, mute: Option<bool>) {
        let Some(ui) = self.ui() else { return };
        self.audio_hold.insert(key.to_string(), Instant::now());
        let muted = mute.unwrap_or(false);
        match key {
            MASTER => {
                if let Some(v) = level {
                    ui.set_master(v);
                }
                ui.set_master_muted(muted);
                self.audio(level.map_or(audio::Command::MasterMute(muted), audio::Command::Master));
            }
            MIC => {
                if let Some(v) = level {
                    ui.set_mic(v);
                    self.audio(audio::Command::Mic(v));
                } else {
                    ui.set_mic_muted(muted);
                    self.audio(audio::Command::MicMute(muted));
                }
            }
            _ => {
                for row in 0..self.apps_model.row_count() {
                    if let Some(mut app) = self.apps_model.row_data(row)
                        && app.key == key
                    {
                        app.level = level.unwrap_or(app.level);
                        app.muted = muted;
                        self.apps_model.set_row_data(row, app);
                    }
                }
                let key = key.to_string();
                self.audio(level.map_or(audio::Command::SessionMute(key.clone(), muted), |v| audio::Command::Session(key, v)));
            }
        }
    }

    /// Teste: um mixer fictício relido a cada 150 ms com a ordem e quem está tocando mudando
    /// (o pior caso para quem está arrastando). Nada chega ao som de verdade.
    fn demo_mixer(&mut self, turn: u32) {
        self.audio = None;
        let app = |name: &str, path: &str, level: f32, active: bool| audio::AppSession {
            key: name.to_lowercase(),
            name: name.into(),
            path: path.into(),
            pids: vec![1],
            level,
            muted: false,
            active,
            system: path.is_empty(),
        };
        let mut sessions = vec![
            app("Explorador", r"C:\Windows\explorer.exe", 0.8, turn.is_multiple_of(2)),
            app("Bloco de Notas", r"C:\Windows\notepad.exe", 0.35, turn.is_multiple_of(3)),
            app("Registro", r"C:\Windows\regedit.exe", 1.0, false),
            app("Sons do sistema", "", 0.6, false),
        ];
        for s in &mut sessions {
            if let Some(shown) = self.apps_model.iter().find(|a| a.key == s.key.as_str()) {
                (s.level, s.muted) = (shown.level, shown.muted);
            }
        }
        if turn % 2 == 1 {
            sessions.reverse();
        }
        let device = |id: &str, name: &str, flow, default| audio::Device { id: id.into(), name: name.into(), flow, default };
        self.on_audio(AudioState {
            outputs: vec![device("a", "Alto-falantes (Placa de som)", "render", true), device("b", "Fones de ouvido (Bluetooth)", "render", false)],
            inputs: vec![device("c", "Microfone (Webcam)", "capture", true)],
            master: Some(0.5),
            master_muted: false,
            mic: Some(0.7),
            mic_muted: false,
            sessions,
        });
        launcher::later(Duration::from_millis(150), move |app| app.demo_mixer(turn + 1));
    }

    fn audio(&self, command: audio::Command) {
        if let Some(a) = self.audio.as_ref() {
            a.send(command);
        }
    }

    // ---------- mercado e notícias ----------

    fn refresh_feed(&mut self, which: &'static str, force: bool) {
        if !force && self.feeds_at.get(which).is_some_and(|t| t.elapsed() < FEED_EVERY) {
            return;
        }
        self.feeds_at.insert(which, Instant::now());
        if let Some(ui) = self.ui() {
            ui.set_feed_status("Atualizando…".into());
        }
        let symbols = self.settings.market_symbols.clone();
        let sources: Vec<String> = self.settings.news_sources.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        std::thread::spawn(move || {
            let http = ventude_limits::Net;
            let store = Store::open_default().ok();
            let rows: Vec<Row> = if which == "market" {
                market::quotes(&http, store.as_ref(), &market::parse_watchlist(&symbols), force)
                    .iter()
                    .map(|q| {
                        let change = q.change_pct.map(|c| format!("{}{:.2}%", if c >= 0.0 { "+" } else { "" }, c).replace('.', ",")).unwrap_or_default();
                        Row {
                            title: q.name.clone(),
                            detail: if change.is_empty() { q.symbol.clone() } else { format!("{} · {change}", q.symbol) },
                            value: market::format_price(q),
                            change: q.change_pct.unwrap_or(0.0),
                            link: String::new(),
                        }
                    })
                    .collect()
            } else {
                let now = ventude_core::store::now_ts();
                news::fetch(&http, store.as_ref(), &sources, force)
                    .into_iter()
                    .take(40)
                    .map(|n| Row {
                        detail: if n.published > 0.0 { format!("{} · {}", n.source, fmt::ago(Some(n.published), now)) } else { n.source.clone() },
                        title: n.title,
                        value: String::new(),
                        change: 0.0,
                        link: n.link,
                    })
                    .collect()
            };
            on_ui(move |app| {
                let Some(ui) = app.ui() else { return };
                let empty = rows.is_empty();
                let data = model(rows.into_iter().map(Row::data).collect());
                if which == "market" {
                    ui.set_quotes(data);
                } else {
                    ui.set_news(data);
                }
                ui.set_feed_status(if empty { "Sem conexão".into() } else { SharedString::new() });
            });
        });
    }

    fn tab_changed(&mut self, tab: &str) {
        // lembra a página aberta de cada grupo (clicar na aba fechada volta nela)
        if let Some(group) = TAB_GROUPS.iter().find(|g| g.contains(&tab))
            && self.tab_memory.get(group[0]).map(String::as_str) != Some(tab)
        {
            self.tab_memory.insert(group[0], tab.to_string());
            if let Some(ui) = self.ui() {
                ui.set_tabs(model(self.tab_groups()));
            }
        }
        self.sync_hw_mode();
        self.sync_hardware();
        if tab == "audio" {
            // reabrir a aba reordena (quem está tocando primeiro); aberta, a ordem não muda
            self.apps_model.clear();
            self.audio(audio::Command::Refresh);
        }
        self.audio(audio::Command::Watch(tab == "audio"));
        match tab {
            "market" => self.refresh_feed("market", false),
            "news" => self.refresh_feed("news", false),
            "weather" if self.forecast.is_none() => self.refresh_weather(false),
            "limits" => self.sync_limits(),
            "home" => self.sync_media(),
            _ => {}
        }
    }

    // ---------- controles ----------

    fn toggle_night_light(&mut self) {
        let on = !ventude_win::nightlight::state().unwrap_or(false);
        if ventude_win::nightlight::set_on(on) {
            if let Some(ui) = self.ui() {
                ui.set_night_light(on);
            }
        } else {
            let _ = ventude_win::launch::open("ms-settings:nightlight", 0);
        }
    }

    fn toggle_caffeine(&mut self) {
        self.caffeine = !self.caffeine;
        ventude_win::power::keep_awake(self.caffeine);
        if let Some(ui) = self.ui() {
            ui.set_caffeine(self.caffeine);
        }
    }

    // ---------- ações da busca (Lançador) ----------

    /// Executa o que um resultado da busca pede; devolve a mensagem para mostrar ("" = nada).
    fn run_action(&mut self, action: Action) -> String {
        // Teste: só o que fica no sandbox roda de verdade; abrir apps, energia, cafeína e área de
        // transferência viram uma linha em `acao.txt` (nunca bloqueia ou desliga o PC de quem testa).
        if let Some(dir) = test_dir()
            && !matches!(action, Action::Task(_) | Action::Event { .. } | Action::Timer(_) | Action::Pomodoro | Action::StopTimer | Action::Tab(_) | Action::Settings | Action::Power(_) | Action::Qr(_) | Action::Tool(_))
        {
            let line = format!("{action:?}");
            log::info!("teste: {line}");
            let _ = std::fs::write(dir.join("acao.txt"), &line);
            return format!("(teste) {line}");
        }
        match action {
            Action::Copy(text) => {
                ventude_win::clipboard::set_text(&text);
                format!("{text} copiado")
            }
            Action::Task(text) => {
                let Some(store) = self.store.as_ref() else { return String::new() };
                let list = match store.lists().ok().and_then(|l| l.into_iter().next()) {
                    Some(l) => Some(l),
                    None => store.add_list("Geral").ok(),
                };
                if let Some(list) = list {
                    let _ = store.add_item(list.id, &text);
                }
                self.load_panel();
                format!("Tarefa criada: {text}")
            }
            Action::Event { title, day, start, end } => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.add_event(&title, day, start, end);
                }
                self.load_panel();
                format!("Agendado: {title}")
            }
            Action::Timer(seconds) => {
                self.countdown.start(seconds, Instant::now());
                self.countdown_tick();
                format!("Timer de {} iniciado", ventude_core::timer::countdown(seconds))
            }
            Action::Pomodoro => {
                self.countdown.start_pomodoro(Instant::now());
                self.countdown_tick();
                "Pomodoro iniciado: 25 min de foco".into()
            }
            Action::StopTimer => {
                self.countdown.stop();
                self.countdown_tick();
                "Timer parado".into()
            }
            Action::Caffeine(seconds) => {
                if !self.caffeine {
                    self.toggle_caffeine();
                }
                self.caffeine_until = seconds.map(|s| Instant::now() + Duration::from_secs_f64(s));
                match seconds {
                    Some(s) => format!("Cafeína ligada por {}", ventude_core::timer::countdown(s)),
                    None => "Cafeína ligada até você desligar".into(),
                }
            }
            Action::CaffeineOff => {
                if self.caffeine {
                    self.toggle_caffeine();
                }
                self.caffeine_until = None;
                "Cafeína desligada".into()
            }
            // Energia passa pela tela de bloqueio / cortina; no teste, só a ação final vira `acao.txt`.
            Action::Power(key) => self.request_power(key),
            Action::Tab(tab) => {
                self.set_user_hidden(false);
                self.open_pinned();
                if let Some(ui) = self.ui() {
                    ui.set_tab(tab.into());
                }
                self.tab_changed(tab);
                String::new()
            }
            Action::Settings => {
                self.open_settings();
                String::new()
            }
            Action::Open { kind, target, label } => self.open_saved(&kind, &target, &label),
            Action::Qr(text) => {
                self.show_qr(&text);
                String::new()
            }
            Action::Tool(tool) => {
                // Espera o Lançador sumir para a captura não sair com ele na foto.
                launcher::later(Duration::from_millis(220), move |app| app.start_tool(tool));
                String::new()
            }
            Action::Reveal(path) => match command::reveal(&path, self.explorer_exe().as_deref()) {
                Ok(()) => String::new(),
                Err(e) => format!("Não deu para abrir a pasta: {e}"),
            },
            Action::Web(text) => {
                let _ = ventude_win::launch::open(&command::web_url(&text), 0);
                "Abrindo o navegador".into()
            }
            Action::Terminal(folder) => match ventude_win::launch::open_terminal(&folder) {
                Ok(()) => "Terminal aberto na pasta".into(),
                Err(e) => format!("Não deu para abrir o Terminal: {e}"),
            },
            Action::Editor(folder) => match ventude_win::launch::open_in_editor(&folder) {
                Ok(name) => format!("Abrindo no {name}"),
                Err(e) => e,
            },
            Action::Agent(folder) => {
                let cmd = if self.settings.agent_command.trim().is_empty() { "claude".to_string() } else { self.settings.agent_command.clone() };
                match ventude_win::launch::open_agent(&folder, &cmd) {
                    Ok(()) => format!("Agente {cmd} aberto"),
                    Err(e) => format!("Não deu para abrir o agente: {e}"),
                }
            }
            Action::Activate(hwnd) => {
                ventude_win::taskbar::activate(hwnd);
                String::new()
            }
        }
    }

    /// Abre um app, pasta, arquivo, site... Um app cujo atalho sumiu é procurado pelo nome entre os
    /// instalados, aberto e o fixado é consertado ("O caminho não existe mais").
    fn open_saved(&mut self, kind: &str, target: &str, label: &str) -> String {
        let explorer = self.explorer_exe();
        // "Explorador de Arquivos" na busca, no Iniciar ou nos Atalhos: abre o do Ventude.
        if explorer.is_some() && command::is_windows_explorer(target, label) {
            self.open_explorer(None);
            return format!("Abrindo {label}");
        }
        let mut result = command::open_target(kind, target, explorer.as_deref());
        let (mut kind, mut target) = (kind.to_string(), target.to_string());
        if result.as_ref().is_err_and(|e| e == command::MISSING) && matches!(kind.as_str(), "app" | "file") {
            let found = self.launcher.finder.find_app(label).or_else(|| self.launcher.finder.find_app(&command::default_label(&target, &kind)));
            if let Some(found) = found.filter(|f| !f.path.eq_ignore_ascii_case(&target)) {
                let new_kind = if found.kind == "uwp" { "uwp" } else { "app" };
                if command::open_target(new_kind, &found.path, None).is_ok() {
                    log::info!("{label} mudou de lugar: {target} -> {}", found.path);
                    if let Some(store) = self.store.as_ref() {
                        let _ = store.retarget(&target, new_kind, &found.path);
                    }
                    kind = new_kind.into();
                    target = found.path;
                    result = Ok(());
                }
            }
        }
        match result {
            Ok(()) => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.record_launch(&kind, label, &target, None);
                }
                format!("Abrindo {label}")
            }
            Err(e) => format!("Não deu para abrir: {e}"),
        }
    }

    /// Abre o explorador (o do Ventude; com ele desligado, o do Windows) no Início ou numa pasta.
    fn open_explorer(&mut self, folder: Option<std::path::PathBuf>) {
        if test_dir().is_some() {
            test_action(&format!("explorador {}", if folder.is_some() { "pasta" } else { "inicio" }));
            return;
        }
        let exe = self.explorer_exe().unwrap_or_else(|| command::WINDOWS_EXPLORER.into());
        if let Err(e) = std::process::Command::new(exe).args(folder).spawn() {
            self.show_toast("alert", &format!("Não deu para abrir o explorador: {e}"));
        }
    }

    /// O explorador do Ventude (ao lado do executável), se a opção estiver ligada.
    fn explorer_exe(&self) -> Option<std::path::PathBuf> {
        if !self.settings.own_explorer {
            return None;
        }
        if let Some(path) = std::env::var_os("VENTUDE_EXPLORER").map(std::path::PathBuf::from).filter(|p| p.is_file()) {
            return Some(path);
        }
        let exe = std::env::current_exe().ok()?;
        let path = exe.parent()?.join("ventude-explorer.exe");
        path.is_file().then_some(path)
    }

    /// Fixados mudaram (Lançador ou Doca).
    fn pins_changed(&mut self) {
        if self.launcher.visible() {
            // recarrega no próximo giro (estamos dentro de um callback do Lançador)
            launcher::later(Duration::ZERO, |app| app.refresh_launcher_pins());
        }
        self.dock_pins_changed();
    }

    fn refresh_launcher_pins(&mut self) {
        self.launcher_pins();
    }

    /// Aviso que fica mesmo com a ilha escondida: balão do Windows pela bandeja.
    fn notify(&mut self, title: &str, text: &str) {
        self.record_notice(title, text, "info", "");
        if let Some(host) = self.host.as_ref() {
            host.balloon(title, text);
        }
    }

    // ---------- Doca e Ajustes (preenchidos nos módulos deles) ----------

    fn open_settings(&mut self) {
        self.open_settings_at("");
    }

    // ---------- Controles (Win + A) ----------

    fn toggle_controls(&mut self) {
        if self.ui().is_some_and(|u| u.get_expanded() && u.get_controls()) {
            if let Some(ui) = self.ui() {
                ui.invoke_close_panel();
            }
            return;
        }
        self.open_controls();
    }

    pub fn open_controls(&mut self) {
        self.set_user_hidden(false);
        if let Some(ui) = self.ui() {
            ui.set_controls(true);
        }
        self.dock_controls_state(true);
        self.audio(audio::Command::Watch(true));
        self.refresh_controls();
        self.open_pinned();
        self.read_radios();
    }

    /// Nome do Wi-Fi numa thread (a API do Windows bloqueia).
    fn read_radios(&self) {
        if test_dir().is_some() {
            return;
        }
        std::thread::spawn(|| {
            let wifi = ventude_win::radios::wifi_ssid();
            on_ui(move |app| {
                app.wifi_name = wifi;
                app.refresh_controls();
            });
        });
    }

    /// As 8 teclas rápidas com o estado de agora.
    fn refresh_controls(&self) {
        let Some(ui) = self.ui() else { return };
        if !ui.get_controls() {
            return;
        }
        let tile = |key: &str, icon: &str, title: &str, state: &str, on: bool| QuickTile {
            key: key.into(),
            icon: icon.into(),
            title: title.into(),
            state: state.into(),
            on,
        };
        let network = match ventude_win::hardware::network_kind() {
            "wifi" => tile("network", "wifi", "Wi-Fi", self.wifi_name.as_deref().unwrap_or("Conectado"), true),
            "ethernet" => tile("network", "ethernet", "Rede", "Conectado", true),
            _ => tile("network", "wifi-off", "Rede", "Sem conexão", false),
        };
        let mic = if !ui.get_has_mic() {
            tile("mic", "mic", "Microfone", "Nenhum", false)
        } else if ui.get_mic_muted() {
            tile("mic", "mic-off", "Microfone", "Mudo", false)
        } else {
            tile("mic", "mic", "Microfone", "Ligado", true)
        };
        let running = self.countdown.state.is_some();
        let night = match ventude_win::nightlight::state() {
            Some(true) => tile("night", "night", "Luz noturna", "Ligada", true),
            Some(false) => tile("night", "night", "Luz noturna", "Desligada", false),
            None => tile("night", "night", "Luz noturna", "Configurar", false),
        };
        let quiet = self.settings.quiet_mode;
        // Ventude 3: as ferramentas da tela viraram teclas; saíram Bluetooth e Projetar (a busca
        // ainda acha "bluetooth"; Projetar era só o Win + P).
        let tiles = vec![
            network,
            tile("caffeine", "coffee", "Cafeína", if self.caffeine { "Tela acesa" } else { "Desligada" }, self.caffeine),
            mic,
            tile("focus", "focus", "Foco 25", if running { "Em andamento" } else { "25 min" }, running),
            night,
            tile("quiet", if quiet { "bell-off" } else { "bell" }, "Silêncio", if quiet { "Só o essencial" } else { "Avisos ligados" }, quiet),
            tile("color", "pipette", "Conta-gotas", "Copia uma cor", false),
            tile("ocr", "scan", "Texto da tela", "Copia o texto", false),
        ];
        ui.set_quick_tiles(model(tiles));
    }

    fn quick(&mut self, key: &str) {
        let close = |app: &mut App| {
            if let Some(ui) = app.ui() {
                ui.invoke_close_panel();
            }
        };
        match key {
            "network" => {
                close(self);
                let _ = self.run_action(Action::Open { kind: "system".into(), target: "ms-settings:network-status".into(), label: "Rede".into() });
            }
            "color" | "ocr" => {
                let mode: &'static str = if key == "color" { "color" } else { "ocr" };
                close(self);
                launcher::later(Duration::from_millis(220), move |app| app.start_tool(mode));
            }
            "explorer" => {
                close(self);
                self.open_explorer(None);
            }
            "settings" => {
                close(self);
                self.open_settings();
            }
            "search" => {
                close(self);
                launcher::later(Duration::from_millis(120), |app| app.open_launcher("", ""));
            }
            _ if key.starts_with("folder:") => {
                close(self);
                let folder = ventude_win::folders::known_folders().into_iter().find(|k| Some(k.key) == key.strip_prefix("folder:"));
                self.open_explorer(folder.map(|f| f.path));
            }
            _ if key.starts_with("timer:") => {
                if let Ok(minutes) = key["timer:".len()..].parse::<f64>() {
                    let _ = self.run_action(Action::Timer(minutes * 60.0));
                }
            }
            "caffeine" => {
                self.caffeine_until = None;
                self.toggle_caffeine();
            }
            "mic" => self.audio(audio::Command::ToggleMic),
            "focus" => {
                if self.countdown.state.is_some() {
                    self.countdown.stop();
                } else {
                    self.countdown.start_pomodoro(Instant::now());
                }
                self.countdown_tick();
            }
            "night" => {
                if ventude_win::nightlight::state().is_none() {
                    close(self);
                    let _ = self.run_action(Action::Open { kind: "system".into(), target: "ms-settings:nightlight".into(), label: "Luz noturna".into() });
                } else {
                    self.toggle_night_light();
                }
            }
            "project" => {
                close(self);
                if test_dir().is_none() {
                    later_ms(200, || ventude_win::keys::send_combo(&[0x5B, 0x50]));
                }
            }
            "quiet" => {
                self.settings.quiet_mode = !self.settings.quiet_mode;
                if let Some(store) = self.store.as_ref() {
                    let _ = store.set_setting("quiet_mode", &serde_json::json!(self.settings.quiet_mode));
                }
            }
            _ => {}
        }
        self.refresh_controls();
    }

    fn controls_link(&mut self, link: &str) {
        match link {
            "audio" => {
                if let Some(ui) = self.ui() {
                    ui.set_controls(false);
                    ui.set_tab("audio".into());
                }
                self.tab_changed("audio");
            }
            "background" | "notifications" => {
                if let Some(ui) = self.ui() {
                    ui.invoke_close_panel();
                }
                let page = link.to_string();
                launcher::later(Duration::from_millis(160), move |app| app.open_launcher("", &page));
            }
            _ => {
                if let Some(ui) = self.ui() {
                    ui.invoke_close_panel();
                }
                let _ = self.run_action(Action::Open { kind: "system".into(), target: "ms-settings:".into(), label: "Configurações".into() });
            }
        }
    }

    // ---------- tecla Windows ----------

    fn sync_keys(&mut self) {
        let s = &self.settings;
        let shell_on = s.replace_taskbar || s.replace_start_menu;
        let features = ventude_win::keys::Features {
            launcher: s.replace_start_menu,
            controls: shell_on && s.hotkey_controls,
            slots: s.replace_taskbar && s.hotkey_dock_numbers,
            triple: s.win_triple_hide,
        };
        if !features.any() || test_dir().is_some() {
            self.keys = None;
            return;
        }
        match self.keys.as_ref() {
            Some(hook) => hook.set_features(features),
            None => self.keys = ventude_win::keys::KeyboardHook::install(features, |event| on_ui(move |app| app.on_win_key(event))),
        }
    }

    fn on_win_key(&mut self, event: ventude_win::keys::KeyEvent) {
        use ventude_win::keys::KeyEvent;
        match event {
            KeyEvent::Start => self.toggle_launcher(),
            KeyEvent::Search => self.open_launcher("", ""),
            KeyEvent::Controls => self.toggle_controls(),
            KeyEvent::Triple => self.toggle_hole(),
            KeyEvent::Slot(n, new) => self.dock_slot(n, new),
        }
    }

    /// Topo do monitor escolhido em Ajustes, centralizada.
    fn place(&self) {
        let Some(ui) = self.ui() else { return };
        let monitors = ventude_surface::monitors();
        let Some(monitor) = monitors.get(self.settings.monitor_index as usize).or(monitors.first()) else { return };
        let (mx, my, mw, _) = monitor.rect;
        let width = (SURFACE.0 * monitor.scale).round() as i32;
        if test_dir().is_some() {
            ventude_surface::place(ui.window(), -32000, my, SURFACE.0, SURFACE.1);
            return;
        }
        ventude_surface::place(ui.window(), mx + (mw - width) / 2, my, SURFACE.0, SURFACE.1);
    }
}

/// Leitura de hardware numa thread própria; o modo diz o ritmo (e se lê os processos).
fn hardware_worker(modes: Receiver<HwMode>) {
    let spawned = std::thread::Builder::new().name("ventude-hardware".into()).spawn(move || {
        let mut sampler = Sampler::new();
        let mut mode = HwMode::Off;
        loop {
            let wait = match mode {
                HwMode::Live { .. } => Duration::from_millis(hardware::INTERVAL_MS),
                HwMode::Alerts => Duration::from_millis(hardware::ALERT_INTERVAL_MS),
                HwMode::Off => Duration::from_secs(3600),
            };
            match modes.recv_timeout(wait) {
                Ok(m) => {
                    mode = m;
                    while let Ok(m) = modes.try_recv() {
                        mode = m;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let snap = match mode {
                HwMode::Live { detail } => sampler.sample(detail, true, false),
                HwMode::Alerts => sampler.sample(false, false, true),
                HwMode::Off => continue,
            };
            on_ui(move |app| app.on_snapshot(snap));
        }
    });
    if let Err(e) = spawned {
        log::warn!("hardware: {e}");
    }
}

fn repeat(every: Duration, f: impl Fn() + 'static) -> Timer {
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, every, f);
    timer
}

pub fn run() -> Result<(), slint::PlatformError> {
    let store = Store::open_default().map_err(|e| log::warn!("banco: {e}")).ok();
    let settings = store.as_ref().and_then(|s| s.load_settings().ok()).unwrap_or_default();
    let ui = Island::new()?;
    let apps_model = Rc::new(VecModel::<AppVolume>::default());
    ui.set_apps(ModelRc::from(apps_model.clone()));
    let (hw, hw_rx) = mpsc::channel();
    hardware_worker(hw_rx);

    let limits = Limits::load(store.as_ref(), paths::user_home());
    let media = Media::start(&settings.media_source, Box::new(|state, art| on_ui(move |app| app.on_media(state, art))));
    let audio = Audio::start(Box::new(|state| on_ui(move |app| app.on_audio(state))));

    // Fechar o painel (por qualquer caminho): hardware volta ao ritmo lento e o som para de ser lido.
    let weak = ui.as_weak();
    let was_open = std::cell::Cell::new(false);
    let watcher = repeat(Duration::from_millis(400), move || {
        let open = weak.upgrade().is_some_and(|u| u.get_expanded());
        if open != was_open.replace(open) && !open {
            with_app(App::on_closed);
        }
    });
    let timers = vec![
        repeat(Duration::from_secs(1), || with_app(App::tick)),
        // O verso da letra troca na hora certa (só com o painel aberto e a música tocando).
        repeat(Duration::from_millis(250), || with_app(App::lyric_tick)),
        repeat(Duration::from_secs(2), || with_app(App::privacy_tick)),
        repeat(Duration::from_secs(30), || with_app(App::limits_tick)),
        repeat(WEATHER_EVERY, || with_app(move |app| app.refresh_weather(false))),
        repeat(Duration::from_millis(700), || with_app(App::check_fullscreen)),
        watcher,
    ];

    let app = App {
        ui: ui.as_weak(),
        store,
        apps_model: apps_model.clone(),
        app_icons: HashMap::new(),
        audio_hold: HashMap::new(),
        cal_month: None,
        cal_day: None,
        settings,
        limits,
        limits_status: String::new(),
        media: Some(media),
        media_state: None,
        lyrics: None,
        lyrics_key: String::new(),
        lyrics_pending: Default::default(),
        art: None,
        audio: Some(audio),
        forecast: None,
        located: None,
        weather_busy: false,
        monitor: Monitor::default(),
        hw,
        hw_mode: HwMode::Off,
        caffeine: false,
        wifi_name: None,
        toast_until: None,
        feeds_at: HashMap::new(),
        host: Host::create(|event| with_app(move |app| app.on_host(event))),
        menu: None,
        tray_tip: String::new(),
        user_hidden: false,
        auto_hidden: false,
        ipc_recent: Vec::new(),
        launcher: LauncherState::new(),
        dock: DockState::new(),
        previews: PreviewState::default(),
        prefs: PrefsState::default(),
        fx: FxState::default(),
        center: CenterState::default(),
        update: UpdateState::default(),
        pages: PagesState::default(),
        tools: ToolsState::default(),
        hole: HoleState::default(),
        echo: EchoState::default(),
        menu_ctx: MenuCtx::Tray,
        countdown: ventude_core::timer::Timer::default(),
        caffeine_until: None,
        power_pending: ventude_win::power::update_pending(),
        tab_memory: HashMap::new(),
        volume_flash_seq: 0,
        keys: None,
        _timers: timers,
    };
    if let Some(host) = app.host.as_ref() {
        host.set_hotkey(app.settings.hotkey_enabled && test_dir().is_none());
    }
    app.apply_settings();
    app.load_panel();
    app.place();
    ui.set_night_light(ventude_win::nightlight::state().unwrap_or(false));
    APP.with(|a| *a.borrow_mut() = Some(app));
    with_app(move |app| {
        if test_dir().is_none() {
            app.update_tray();
        }
        app.sync_keys();
        if !app.settings.replace_taskbar && test_dir().is_none() {
            recover_taskbar();
        }
        app.sync_dock();
        app.load_notices();
        if let Some(ui) = app.ui() {
            ui.set_power_pending(app.power_pending);
        }
        app.init_pages();
        app.sync_echoes();
        app.sync_windows_notices();
        app.notices_changed();
        launcher::later(Duration::from_millis(400), App::maybe_greet);
        // Como no Python: procura atualização uns segundos depois de abrir (só no app instalado).
        launcher::later(Duration::from_secs(8), |app| app.check_updates(false));
        app.sync_limits();
        app.tick();
        app.sync_hw_mode();
        app.audio(audio::Command::Refresh);
        app.refresh_weather(false);
    });
    // Primeira consulta dos limites logo depois de abrir.
    Timer::single_shot(Duration::from_millis(600), || with_app(App::limits_tick));

    ui.on_opened(|| {
        with_app(move |app| {
            // o calendário sempre reabre em hoje
            (app.cal_month, app.cal_day) = (None, None);
            app.load_panel();
            if let Some(ui) = app.ui() {
                ui.set_night_light(ventude_win::nightlight::state().unwrap_or(false));
                let tab = ui.get_tab().to_string();
                app.tab_changed(&tab);
            }
        })
    });
    ui.on_closed(|| with_app(App::on_closed));
    ventude_surface::on_active_changed(ui.window(), |active| with_app(move |app| app.on_island_active(active)));
    if test_dir().is_none() {
        ipc::serve(|payload| on_ui(move |app| app.on_ipc(payload)));
    }
    ui.on_toggle_task(|id| with_app(move |app| app.toggle_task(id)));
    ui.on_new_task(|text| {
        with_app(move |app| {
            if !text.trim().is_empty() {
                let _ = app.run_action(Action::Task(text.trim().to_string()));
            }
        })
    });
    ui.on_calendar(|command| with_app(move |app| app.calendar(&command)));
    ui.on_add_event(|title, time| with_app_ret(|app| app.add_calendar_event(&title, &time)).unwrap_or_default().into());
    ui.on_delete_event(|id| {
        with_app(move |app| {
            if let Some(store) = app.store.as_ref() {
                let _ = store.remove_event(id as i64);
            }
            app.load_panel();
        })
    });
    ui.on_refresh_limits(|| with_app(App::refresh_limits));
    ui.on_tab_changed(|tab| with_app(move |app| app.tab_changed(&tab)));
    ui.on_media_command(|c| with_app(move |app| app.media_command(&c)));
    ui.on_privacy_mic(|| with_app(|app| app.audio(audio::Command::ToggleMic)));
    ui.on_power_menu(|| with_app(App::power_menu));
    ui.on_open_controls_panel(|| with_app(App::open_controls));
    ui.on_tab_key(|text| with_app_ret(move |app| app.tab_key(&text)).unwrap_or(false));
    ui.on_pill_wheel(|step| with_app(move |app| app.pill_wheel(step)));
    ui.on_seek(|v| with_app(move |app| app.seek(v)));
    ui.on_set_master(|v| with_app(move |app| app.change_volume(MASTER, Some(v), None)));
    ui.on_toggle_master_mute(|| {
        with_app(move |app| {
            let muted = app.ui().is_some_and(|u| u.get_master_muted());
            app.change_volume(MASTER, None, Some(!muted));
        })
    });
    ui.on_set_mic(|v| with_app(move |app| app.change_volume(MIC, Some(v), None)));
    ui.on_toggle_mic_mute(|| with_app(move |app| app.audio(audio::Command::ToggleMic)));
    ui.on_set_default_device(|id| with_app(move |app| app.audio(audio::Command::Default(id.to_string()))));
    ui.on_set_app_volume(|key, v| with_app(move |app| app.change_volume(&key, Some(v), None)));
    ui.on_toggle_app_mute(|key, mute| with_app(move |app| app.change_volume(&key, None, Some(mute))));
    ui.on_toggle_night_light(|| with_app(App::toggle_night_light));
    ui.on_toggle_caffeine(|| with_app(App::toggle_caffeine));
    ui.on_lock(|| {
        with_app(|app| {
            let _ = app.request_power("lock");
        })
    });
    ui.on_open_link(|link| {
        if link.starts_with("https://") || link.starts_with("http://") {
            let _ = ventude_win::launch::open(&link, 0);
        }
    });
    ui.on_refresh_weather(|| with_app(move |app| app.refresh_weather(true)));
    ui.on_quick(|key| with_app(move |app| app.quick(&key)));
    ui.on_controls_link(|link| with_app(move |app| app.controls_link(&link)));
    ui.on_countdown_clicked(|| {
        with_app(move |app| {
            app.countdown.toggle_pause(Instant::now());
            app.countdown_tick();
        })
    });
    if let Some(dir) = test_dir()
        && let Ok(what) = std::env::var("VENTUDE_TEST_OPEN")
    {
        // Teste: abre o Lançador sozinho e fotografa a janela dele também.
        let text = std::env::var("VENTUDE_TEST_QUERY").unwrap_or_default();
        Timer::single_shot(Duration::from_millis(1500), move || {
            with_app(move |app| {
                if what.contains("launcher") {
                    app.open_launcher(&text, "");
                }
                if what.contains("controls") {
                    app.open_controls();
                }
                if what.contains("mixer") {
                    app.demo_mixer(0);
                }
                if what.contains("demo") {
                    app.demo_home(what.contains("music"));
                }
                if what.contains("lock") {
                    app.show_lock(false, false);
                }
                if what.contains("farewell") {
                    let key = std::env::var("VENTUDE_TEST_POWER").unwrap_or_else(|_| "shutdown".into());
                    let _ = app.request_power(&key);
                }
                if what.contains("greet") {
                    app.maybe_greet();
                }
                if what.contains("notifications") {
                    app.record_notice("Claude em 80%", "Janela de 5 horas · renova às 15:40", "limits", "gauge");
                    app.record_notice("Reunião em 10 min", "Daily do time · 10:30", "agenda", "calendar");
                    app.record_notice("GPU a 86 °C", "Jogo em tela cheia", "hardware", "thermo");
                    app.open_launcher("", "notifications");
                }
                if what.contains("background") {
                    app.open_launcher("", "background");
                }
                if what.contains("tool-color") {
                    app.start_tool("color");
                }
                if what.contains("tool-ocr") {
                    app.start_tool("ocr");
                }
                if what.contains("qr") {
                    app.show_qr("https://github.com/3Gb3/Ventude");
                }
                if what.contains("hole") {
                    launcher::later(Duration::from_millis(600), App::toggle_hole);
                }
                if what.contains("samples") {
                    app.sample_pages();
                }
                if let Ok(tab) = std::env::var("VENTUDE_TEST_TAB") {
                    app.show_island_tab(&tab);
                }
                if what.contains("settings") {
                    app.open_settings_at(&std::env::var("VENTUDE_TEST_SECTION").unwrap_or_default());
                }
            })
        });
        let shots = Timer::default();
        shots.start(TimerMode::Repeated, Duration::from_millis(500), move || {
            let dir = dir.clone();
            with_app(move |app| {
                if let Some(ui) = app.launcher.ui() {
                    snapshot_window(ui.window(), &dir, "lancador");
                }
                if let Some(menu) = app.menu.as_ref() {
                    snapshot_window(menu.window(), &dir, "menu");
                }
                if let Some(dock) = app.dock.windows().first() {
                    snapshot_window(dock, &dir, "doca");
                }
                if let Some(prefs) = app.prefs.window() {
                    snapshot_window(prefs, &dir, "ajustes");
                }
                if let Some(w) = app.fx.curtain_window() {
                    snapshot_window(w, &dir, "cortina");
                }
                if let Some(w) = app.fx.lock_window() {
                    snapshot_window(w, &dir, "bloqueio");
                }
                if let Some(w) = app.tools.window() {
                    snapshot_window(w, &dir, "captura");
                }
                if let Some(w) = app.previews_window() {
                    snapshot_window(w, &dir, "previas");
                }
                if let Some(w) = app.hole.window() {
                    snapshot_window(w, &dir, "buraco");
                }
                if let Some(w) = app.echo.first() {
                    snapshot_window(w, &dir, "eco");
                }
            })
        });
        std::mem::forget(shots);
    }
    ui.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
    ventude_surface::on_display_change(|| {
        with_app(move |app| {
            app.place();
            app.dock_display_changed();
            app.sync_echoes();
        })
    });

    ui.show()?;
    let shots = Timer::default();
    if let Some(dir) = test_dir() {
        let weak = ui.as_weak();
        shots.start(TimerMode::Repeated, Duration::from_millis(500), move || {
            if let Some(ui) = weak.upgrade() {
                snapshot(&ui, &dir);
            }
        });
    }
    // Esconder a ilha (tela cheia, bandeja) não pode encerrar o programa.
    slint::run_event_loop_until_quit()?;
    with_app(move |app| {
        app.shutdown_dock();
        if app.caffeine {
            ventude_win::power::keep_awake(false);
        }
    });
    APP.with(|a| a.borrow_mut().take());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(key: &str, level: f32) -> AppVolume {
        AppVolume { key: key.into(), level, ..Default::default() }
    }

    fn shown(m: &VecModel<AppVolume>) -> Vec<(String, f32)> {
        m.iter().map(|a| (a.key.to_string(), a.level)).collect()
    }

    #[test]
    fn mixer_keeps_order_and_held_volume() {
        let m = VecModel::from(vec![app("a", 0.9), app("b", 0.5), app("c", 0.1)]);
        // leitura atrasada, em outra ordem, com um app novo e sem o "c"; "a" está sendo arrastado
        merge_apps(&m, vec![app("d", 1.0), app("b", 0.4), app("a", 0.2)], |k| k == "a");
        assert_eq!(shown(&m), vec![("a".into(), 0.9), ("b".into(), 0.4), ("d".into(), 1.0)]);
        merge_apps(&m, vec![app("a", 0.2), app("b", 0.4), app("d", 1.0)], |_| false);
        assert_eq!(shown(&m)[0], ("a".into(), 0.2));
    }
}
