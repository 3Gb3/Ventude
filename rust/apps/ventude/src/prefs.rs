//! Ajustes: janela própria com as seções do Python (Geral, Ilha, Shell, Bloqueio, Abas, IAs, Sobre).
//! Cada mudança grava no banco na hora e aplica o efeito sem reiniciar.

use std::rc::Rc;
use std::time::Duration;

use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use ventude_core::config::{ANIMATION_SPEEDS, LOCK_PRESETS_MIN, Settings};
use ventude_core::paths;
use ventude_win::registry;

use super::launcher::later;
use super::{App, activate, test_dir, with_app};
use crate::{SettingRow, SettingSection, SettingsWindow};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Ventude";
const WIDTH: f32 = 860.0;
const HEIGHT: f32 = 640.0;

const SECTIONS: &[(&str, &str, &str)] = &[
    ("geral", "Geral", "settings"),
    ("ias", "Limites das IAs", "gauge"),
    ("ilha", "Ilha", "spark"),
    ("abas", "Abas", "home"),
    ("shell", "Ventude Shell", "monitor"),
    ("bloqueio", "Bloqueio", "lock"),
    ("sobre", "Sobre", "info"),
];

const MODULES: &[(&str, &str, &str)] = &[
    ("limits", "IAs", "Anéis e janelas de uso do Claude, Gemini, Grok, Codex, Cursor e Copilot."),
    ("hardware", "Sistema", "Processador, GPU, memória, disco, rede e bateria."),
    ("audio", "Áudio", "Volume de cada app, saída e microfone."),
    ("agenda", "Calendário", "Mês, compromissos e lembretes."),
    ("tasks", "Tarefas", "Listas e tarefas do dia."),
    ("weather", "Clima", "Agora e os próximos dias."),
    ("market", "Mercado", "Bolsa, dólar e cripto."),
    ("news", "Notícias", "Manchetes das fontes escolhidas."),
    ("shortcuts", "Atalhos", "Apps e sites fixados no Início."),
    ("shelf", "Estante", "Arquivos e o que você copiou, à mão."),
];

/// IA, nome, opções de fonte e (segredo, onde pegar).
type Provider = (&'static str, &'static str, &'static [(&'static str, &'static str)], &'static [(&'static str, &'static str, &'static str)]);
const PROVIDERS: &[Provider] = &[
    (
        "claude",
        "Claude",
        &[("Automático", "auto"), ("Claude Code", "code"), ("Site", "web"), ("Desligado", "off")],
        &[("claude_session", "claude.ai (site ou Claude Desktop)", "sessionKey (sk-ant-sid01-…) ou cURL copiado")],
    ),
    ("antigravity", "Gemini · Antigravity", &[("Automático", "auto"), ("Desligado", "off")], &[]),
    (
        "grok",
        "Grok",
        &[("Automático", "auto"), ("CLI", "cli"), ("Site", "web"), ("Desligado", "off")],
        &[("grok_cookie", "grok.com (site, app e bots)", "cURL copiado ou cookie (sso=…; sso-rw=…)")],
    ),
    (
        "codex",
        "Codex · ChatGPT",
        &[("Ligado", "auto"), ("Desligado", "off")],
        &[("codex_session", "chatgpt.com (sem o Codex instalado)", "cURL copiado do chatgpt.com")],
    ),
    (
        "cursor",
        "Cursor",
        &[("Ligado", "auto"), ("Desligado", "off")],
        &[("cursor_cookie", "cursor.com (sem o Cursor instalado)", "WorkosCursorSessionToken=… ou cURL copiado")],
    ),
    (
        "copilot",
        "GitHub Copilot",
        &[("Ligado", "auto"), ("Desligado", "off")],
        &[("copilot_token", "Token (sem o Copilot instalado)", "ghu_… ou gho_…")],
    ),
];

#[derive(Default)]
pub struct PrefsState {
    ui: Option<SettingsWindow>,
    section: String,
    rows: Rc<VecModel<SettingRow>>,
    status: String,
    /// Textos (símbolos, fontes, comando) esperam parar de digitar para atualizar as abas.
    typing: u64,
}

impl PrefsState {
    pub fn window(&self) -> Option<&slint::Window> {
        self.ui.as_ref().map(|u| u.window())
    }
}

fn row(key: &str, kind: &str, title: &str, detail: &str) -> SettingRow {
    SettingRow {
        key: key.into(),
        kind: kind.into(),
        title: title.into(),
        detail: detail.into(),
        on: false,
        index: -1,
        options: ModelRc::default(),
        text: SharedString::default(),
        danger: false,
    }
}

fn header(title: &str, detail: &str) -> SettingRow {
    row("", "header", title, detail)
}

fn note(text: &str) -> SettingRow {
    row("", "note", text, "")
}

fn toggle(key: &str, title: &str, detail: &str, on: bool) -> SettingRow {
    SettingRow { on, ..row(key, "toggle", title, detail) }
}

fn text(key: &str, title: &str, detail: &str, value: &str) -> SettingRow {
    SettingRow { text: value.into(), ..row(key, "text", title, detail) }
}

fn button(key: &str, title: &str, detail: &str, label: &str, danger: bool) -> SettingRow {
    SettingRow { text: label.into(), danger, ..row(key, "button", title, detail) }
}

fn secret(key: &str, title: &str, saved: bool, placeholder: &str) -> SettingRow {
    let detail = if saved { "Salvo (protegido pelo Windows)" } else { "Não configurado" };
    SettingRow { text: placeholder.into(), ..row(&format!("secret:{key}"), "secret", title, detail) }
}

/// Opções de um ajuste de escolha: (texto, valor gravado).
fn choices(key: &str) -> Vec<(String, Value)> {
    let list = |items: &[(&str, Value)]| items.iter().map(|(t, v)| (t.to_string(), v.clone())).collect::<Vec<_>>();
    match key {
        "hover_delay_ms" => list(&[("Na hora", json!(0)), ("150 ms", json!(150)), ("300 ms", json!(300)), ("500 ms", json!(500)), ("800 ms", json!(800))]),
        "collapse_delay_ms" => {
            list(&[("Na hora", json!(0)), ("0,5 s", json!(500)), ("1 s", json!(1000)), ("2 s", json!(2000)), ("5 s", json!(5000))])
        }
        "animation" => ANIMATION_SPEEDS
            .iter()
            .map(|(k, _)| {
                let label = match *k {
                    "nenhuma" => "Nenhuma",
                    "rapida" => "Rápida",
                    "suave" => "Suave",
                    _ => "Normal",
                };
                (label.to_string(), json!(k))
            })
            .collect(),
        "media_source" => list(&[("Só o Spotify", json!("spotify")), ("Qualquer player", json!("any"))]),
        "dock_mode" => list(&[("Esquivar", json!("esquivar")), ("Sempre", json!("sempre")), ("Oculta", json!("oculta"))]),
        "lock_after_min" => std::iter::once(("Nunca".to_string(), json!(0)))
            .chain(LOCK_PRESETS_MIN.iter().map(|m| (if *m >= 60 { format!("{} h", m / 60) } else { format!("{m} min") }, json!(m))))
            .collect(),
        "limits_interval_min" => [2, 5, 10, 15, 30, 60].iter().map(|m| (format!("{m} min"), json!(m))).collect(),
        "monitor_index" => ventude_surface::monitors()
            .iter()
            .enumerate()
            .map(|(i, m)| (format!("{} · {}×{}", i + 1, m.rect.2, m.rect.3), json!(i)))
            .collect(),
        _ => match key.strip_prefix("mode:").and_then(|p| PROVIDERS.iter().find(|(k, ..)| *k == p)) {
            Some((_, _, modes, _)) => modes.iter().map(|(t, v)| (t.to_string(), json!(v))).collect(),
            None => Vec::new(),
        },
    }
}

/// Chave do banco para uma linha (os modos das IAs são `<ia>_mode`).
fn setting_key(key: &str) -> String {
    match key.strip_prefix("mode:") {
        Some(provider) => format!("{provider}_mode"),
        None => key.to_string(),
    }
}

fn autostart_on() -> bool {
    registry::string(registry::HKCU, RUN_KEY, RUN_VALUE).is_some_and(|v| !v.trim().is_empty())
}

fn set_autostart(on: bool) -> bool {
    if on {
        let Ok(exe) = std::env::current_exe() else { return false };
        registry::set_string(registry::HKCU, RUN_KEY, RUN_VALUE, &format!("\"{}\"", exe.display()))
    } else {
        registry::delete_value(registry::HKCU, RUN_KEY, RUN_VALUE)
    }
}

fn same(a: &SettingRow, b: &SettingRow) -> bool {
    a.key == b.key
        && a.kind == b.kind
        && a.title == b.title
        && a.detail == b.detail
        && a.on == b.on
        && a.index == b.index
        && a.text == b.text
        && a.danger == b.danger
        && a.options.row_count() == b.options.row_count()
}

impl App {
    fn prefs_ui(&mut self) -> Option<SettingsWindow> {
        if self.prefs.ui.is_none() {
            let ui = match SettingsWindow::new() {
                Ok(ui) => ui,
                Err(e) => {
                    log::warn!("Ajustes: {e}");
                    return None;
                }
            };
            let sections: Vec<SettingSection> =
                SECTIONS.iter().map(|(k, t, i)| SettingSection { key: (*k).into(), title: (*t).into(), icon: (*i).into() }).collect();
            ui.set_sections(ModelRc::new(VecModel::from(sections)));
            ui.set_rows(self.prefs.rows.clone().into());
            ui.on_pick(|section| with_app(move |app| app.prefs_section(&section)));
            ui.on_toggled(|key| with_app(move |app| app.prefs_toggle(&key)));
            ui.on_chose(|key, index| with_app(move |app| app.prefs_choose(&key, index)));
            ui.on_text_edited(|key, value| with_app(move |app| app.prefs_text(&key, &value)));
            ui.on_pressed(|key| with_app(move |app| app.prefs_button(&key)));
            ui.on_secret_saved(|key, value| with_app(move |app| app.prefs_secret(&key, &value)));
            ui.on_dismiss(|| with_app(App::close_settings));
            ventude_surface::set_activatable(ui.window(), true);
            self.prefs.ui = Some(ui);
        }
        self.prefs.ui.as_ref().map(|u| u.clone_strong())
    }

    /// Abre os Ajustes (na seção pedida, ou onde parou).
    pub fn open_settings_at(&mut self, section: &str) {
        let Some(ui) = self.prefs_ui() else { return };
        if !section.is_empty() && SECTIONS.iter().any(|(k, ..)| *k == section) {
            self.prefs.section = section.to_string();
        } else if self.prefs.section.is_empty() {
            self.prefs.section = "geral".into();
        }
        self.render_prefs(true);
        let monitors = ventude_surface::monitors();
        if let Some(m) = monitors.get(self.settings.monitor_index as usize).or(monitors.first()) {
            let (mx, my, mw, mh) = m.rect;
            let (w, h) = ((WIDTH * m.scale).round() as i32, (HEIGHT * m.scale).round() as i32);
            if test_dir().is_some() {
                ventude_surface::place(ui.window(), -32000, 1400, WIDTH, HEIGHT);
            } else {
                ventude_surface::place(ui.window(), mx + (mw - w) / 2, my + (mh - h) / 2, WIDTH, HEIGHT);
            }
        }
        let _ = ui.show();
        ventude_surface::raise(ui.window());
        activate(ui.window());
    }

    pub fn close_settings(&mut self) {
        if let Some(ui) = self.prefs.ui.as_ref() {
            let _ = ui.hide();
        }
    }

    fn prefs_section(&mut self, section: &str) {
        self.prefs.section = section.to_string();
        self.prefs.status.clear();
        self.render_prefs(true);
    }

    /// Redesenha a seção atual mexendo só nas linhas que mudaram (o campo em edição não perde o foco).
    pub fn render_prefs(&mut self, scroll_top: bool) {
        let rows = self.prefs_rows();
        let model = &self.prefs.rows;
        let same_shape = model.row_count() == rows.len() && rows.iter().enumerate().all(|(i, r)| model.row_data(i).is_some_and(|o| o.key == r.key && o.kind == r.kind));
        if same_shape {
            for (i, r) in rows.into_iter().enumerate() {
                if model.row_data(i).is_some_and(|o| !same(&o, &r)) {
                    model.set_row_data(i, r);
                }
            }
        } else {
            model.set_vec(rows);
        }
        if let Some(ui) = self.prefs.ui.as_ref() {
            ui.set_section(self.prefs.section.as_str().into());
            ui.set_status(self.prefs.status.as_str().into());
            if scroll_top {
                ui.invoke_scroll_top();
            }
        }
    }

    fn choice(&self, key: &str, title: &str, detail: &str) -> SettingRow {
        let options = choices(key);
        let current = self.settings.to_map().get(&setting_key(key)).cloned().unwrap_or(Value::Null);
        let index = options.iter().position(|(_, v)| v == &current || v.as_i64().is_some_and(|n| current.as_i64() == Some(n))).map_or(-1, |i| i as i32);
        let labels: Vec<SharedString> = options.iter().map(|(t, _)| t.as_str().into()).collect();
        SettingRow { index, options: ModelRc::new(VecModel::from(labels)), ..row(key, "choice", title, detail) }
    }

    fn prefs_rows(&self) -> Vec<SettingRow> {
        let s = &self.settings;
        match self.prefs.section.as_str() {
            "ilha" => vec![
                header("Ilha", "O que aparece na pílula fechada e os avisos dela."),
                self.choice("media_source", "Música", "Qual player a ilha mostra e controla. Só o Spotify: ignora vídeos e abas do navegador."),
                toggle("pill_progress", "Andamento da música na ilha", "Linha fina na base da ilha fechada. Clique do meio ou na capa toca/pausa.", s.pill_progress),
                toggle("island_toasts", "Avisos na ilha", "Limites das IAs, lembretes e timer aparecem na própria ilha. Desligado (ou em tela cheia): vão para a bandeja.", s.island_toasts),
                toggle("toast_music", "Música nova na ilha", "Mostra capa e nome quando a faixa troca.", s.toast_music),
                toggle("agenda_reminders", "Lembretes da Agenda", "Avisa 10 e 5 minutos antes dos compromissos com horário.", s.agenda_reminders),
                toggle("pill_weather", "Clima na ilha", "Ícone e temperatura de agora na ilha fechada (cidade da aba Clima).", s.pill_weather),
                toggle("weather_auto_locate", "Achar a cidade sozinho", "Sem cidade escolhida na aba Clima, estima pelo seu IP (ipinfo.io).", s.weather_auto_locate),
                toggle("pill_date", "Data na ilha", "Dia da semana na ilha fechada.", s.pill_date),
                toggle("clipboard_history", "Histórico da área de transferência na Estante", "Guarda os últimos 20 textos, links, cores e imagens que você copia (só na memória).", s.clipboard_history),
                toggle("pill_privacy", "Microfone e câmera em uso na ilha", "Ponto laranja (microfone) e verde (câmera) com o nome do app.", s.pill_privacy),
                toggle("hardware_alerts", "Avisos de temperatura e memória", "Avisa quando a GPU ou o processador passam de 85 °C ou a RAM passa de 92%.", s.hardware_alerts),
                toggle("lyrics_enabled", "Letra da música no Início", "Verso atual sincronizado no player. Busca no lrclib.net (envia só título e artista).", s.lyrics_enabled),
            ],
            "shell" => {
                let explorer = if self.explorer_exe().is_some() {
                    "Pastas e \"Mostrar na pasta\" abrem no explorador próprio (abas, visualização, Terminal e agente no menu)."
                } else {
                    "Compile rust/apps/ventude-explorer para usar o explorador próprio."
                };
                vec![
                    header("Ventude Shell", "Doca flutuante, Lançador unificado e Pesquisa na tecla Windows no lugar da barra do Windows."),
                    toggle("replace_taskbar", "Doca do Ventude", "Substitui a barra do Windows pela cápsula flutuante centrada; hora, data, clima e Controles ficam na ilha.", s.replace_taskbar),
                    toggle("replace_start_menu", "Tecla Windows abre o Lançador", "Win sozinha e Win + S abrem o Lançador. Win + E, D, L, V, Tab e setas continuam do Windows.", s.replace_start_menu),
                    toggle("own_explorer", "Explorador do Ventude", explorer, s.own_explorer),
                    self.choice("dock_mode", "Modo da Doca", "Esquivar recua quando uma janela encosta; Sempre reserva o espaço; Oculta só aparece ao encostar o mouse embaixo."),
                    toggle("taskbar_all_monitors", "Doca em todos os monitores", "", s.taskbar_all_monitors),
                    toggle("island_echo", "Eco nos monitores secundários", "Pílula mínima só com o relógio no topo das outras telas.", s.island_echo),
                    toggle("hotkey_controls", "Win + A abre Controles", "Teclas rápidas (rede, Cafeína, microfone, Foco, Silêncio) direto na ilha.", s.hotkey_controls),
                    toggle("hotkey_dock_numbers", "Win + 1..9 alterna apps da Doca", "Com Shift abre uma nova instância do app.", s.hotkey_dock_numbers),
                    toggle("win_triple_hide", "Windows 3× esconde a ilha", "Aperte a tecla Windows três vezes seguidas para esconder ou mostrar.", s.win_triple_hide),
                    toggle("quiet_mode", "Modo Silêncio", "Suprime avisos informativos na ilha (alertas críticos continuam).", s.quiet_mode),
                    toggle("windows_notifications", "Notificações do Windows", "Mostra as notificações dos outros apps na tela de Notificações do Ventude.", s.windows_notifications),
                    toggle("power_animation", "Animação de energia", "Antes de desligar, reiniciar, suspender, bloquear ou sair, as telas escurecem com um \"Até logo!\".", s.power_animation),
                    toggle("shell_greeting", "Saudação ao ligar", "\"Bom dia!\" na ilha quando o PC liga.", s.shell_greeting),
                    text("agent_command", "Comando do agente", "CLI executada em \"Abrir o agente aqui\" em pastas e repositórios Git.", &s.agent_command),
                ]
            }
            "bloqueio" => vec![
                header("Bloqueio", "Tela de bloqueio do Ventude com hora, música e avisos."),
                self.choice("lock_after_min", "Bloquear depois de", "Tempo parado até a tela de bloqueio aparecer."),
                toggle("lock_require_password", "Pedir a senha do Windows", "Mexer na tela de bloqueio bloqueia o Windows (pede a senha).", s.lock_require_password),
                button("lock-preview", "Ver a tela de bloqueio", "Prévia: aperte uma tecla ou clique para voltar (não bloqueia).", "Ver", false),
            ],
            "abas" => {
                let mut rows = vec![header("Abas", "Desligue o que não usa: a aba some e nada dela roda.")];
                rows.extend(MODULES.iter().map(|(k, t, d)| toggle(&format!("module:{k}"), t, d, s.module_enabled(k))));
                rows.push(text("market_symbols", "Ativos do Mercado", "Símbolo:Nome separados por vírgula (Yahoo Finanças), ex.: PETR4.SA:Petrobras", &s.market_symbols));
                rows.push(text("news_sources", "Fontes de notícias", "Nomes separados por vírgula, ex.: G1, BBC Brasil, Tecnoblog", &s.news_sources));
                rows
            }
            "ias" => {
                let mut rows = vec![
                    header("Limites das IAs", "Ligue as IAs que você usa e escolha quais ganham anel na ilha e no Início."),
                    toggle("pill_rings", "Anéis na ilha", "Liga ou desliga todos os anéis da ilha fechada.", s.pill_rings),
                    toggle("limits_notify", "Avisos", "Notifica ao chegar em 80% e 95% e quando o limite renova.", s.limits_notify),
                    self.choice("limits_interval_min", "Atualizar a cada", "Todas menos o Gemini, que é lido a cada 2 min."),
                    note("O Ventude lê sozinho o login dos apps instalados (Claude Code, Antigravity, Codex, Cursor, Copilot). Os campos de cada IA são só para quem usa pelo site."),
                ];
                for (provider, name, _, secrets) in PROVIDERS {
                    let report = self.limits.report(provider, s);
                    let status = if s.provider_mode(provider) == "off" {
                        "Desligado".to_string()
                    } else if report.has_data() {
                        if report.plan.is_empty() { "Conectado".to_string() } else { format!("Conectado · {}", report.plan) }
                    } else if !report.message.is_empty() {
                        report.message.clone()
                    } else {
                        "Procurando o login…".to_string()
                    };
                    rows.push(header(name, &status));
                    rows.push(self.choice(&format!("mode:{provider}"), "Fonte", ""));
                    rows.push(toggle(&format!("ring:{provider}"), "Anel na ilha e no Início", "", s.ring_enabled(provider)));
                    if *provider == "claude" {
                        rows.push(toggle("claude_refresh_login", "Renovar o login do Claude Code", "Quando o token vence, renova sozinho (como o próprio Claude Code faz).", s.claude_refresh_login));
                    }
                    for (key, title, placeholder) in *secrets {
                        let saved = self.store.as_ref().and_then(|st| st.secret(key).ok()).is_some_and(|v| !v.is_empty());
                        rows.push(secret(key, title, saved, placeholder));
                    }
                }
                rows
            }
            "sobre" => vec![
                header("Ventude", &format!("Versão {} (Rust)", env!("VENTUDE_VERSION"))),
                match &self.update.found {
                    Some(up) => button(
                        "update-install",
                        &format!("Atualizar para a versão {}", up.version),
                        if self.update.status.is_empty() { "Baixa o instalador do GitHub e reabre o Ventude." } else { &self.update.status },
                        "Atualizar",
                        false,
                    ),
                    None => button(
                        "update-check",
                        "Procurar atualização",
                        if self.update.status.is_empty() { "O Ventude também procura sozinho ao abrir." } else { &self.update.status },
                        "Procurar",
                        false,
                    ),
                },
                button("open-data", "Pasta de dados", "Banco, ícones e registros do Ventude.", "Abrir", false),
                button("recover-taskbar", "Trazer a barra do Windows de volta", "Se a barra sumiu e não voltou (por exemplo, depois de uma queda).", "Restaurar", false),
                button("quit", "Sair do Ventude", "Fecha a ilha, a Doca e o Lançador.", "Sair", true),
            ],
            _ => vec![
                header("Geral", "Como a ilha abre, fecha e se mexe."),
                toggle("autostart", "Iniciar com o Windows", "Abre sozinho ao entrar na sua conta.", self.settings.start_with_windows || autostart_on()),
                toggle("hotkey_enabled", "Atalho Ctrl + Alt + Espaço", "Abre e fecha o painel de qualquer lugar.", s.hotkey_enabled),
                toggle("hotkey_command", "Atalho abre a barra de comandos", "Busque apps e crie tarefas (t: …), compromissos (a: … 15h) e timers (timer 15m).", s.hotkey_command),
                toggle("hover_open", "Abrir ao passar o mouse", "Desligado: abre só com clique ou atalho.", s.hover_open),
                self.choice("hover_delay_ms", "Tempo para abrir", "Quanto o mouse precisa ficar sobre a ilha. Um pouco de espera evita aberturas sem querer."),
                toggle("zone_open", "Abrir na aba apontada", "Mouse nos anéis abre a aba IAs; no clima, a aba Clima.", s.zone_open),
                toggle("hide_fullscreen", "Sumir em tela cheia", "Esconde a ilha em jogos, vídeos e apresentações.", s.hide_fullscreen),
                toggle("clock_24h", "Relógio de 24 horas", "", s.clock_24h),
                self.choice("monitor_index", "Monitor", "Onde a ilha aparece."),
                self.choice("collapse_delay_ms", "Fechar o painel", "Depois que o mouse sai."),
                self.choice("animation", "Animação", "Abrir, fechar e trocar de aba."),
            ],
        }
    }

    /// Grava um ajuste (já normalizado pelo `Settings`) e aplica o efeito.
    fn save_setting(&mut self, key: &str, value: Value) {
        let mut map = self.settings.to_map();
        map.insert(key.to_string(), value.clone());
        self.settings = Settings::from_map(&map);
        let stored = self.settings.to_map().get(key).cloned().unwrap_or(value);
        if let Some(store) = self.store.as_ref()
            && let Err(e) = store.set_setting(key, &stored)
        {
            log::warn!("Ajuste {key}: {e}");
        }
        self.setting_changed(key);
    }

    fn setting_changed(&mut self, key: &str) {
        let testing = test_dir().is_some();
        match key {
            "hotkey_enabled" => {
                if let Some(host) = self.host.as_ref() {
                    host.set_hotkey(self.settings.hotkey_enabled && !testing);
                }
            }
            "replace_start_menu" | "hotkey_controls" | "hotkey_dock_numbers" | "win_triple_hide" => self.sync_keys(),
            "replace_taskbar" | "dock_mode" | "taskbar_all_monitors" => {
                self.sync_keys();
                self.sync_dock();
                if let Some(ui) = self.ui() {
                    ui.set_shell_on(self.settings.replace_taskbar);
                }
            }
            "monitor_index" => {
                self.place();
                self.sync_echoes();
            }
            "media_source" => {
                if let Some(media) = self.media.as_ref() {
                    media.set_source(&self.settings.media_source);
                }
            }
            "island_echo" => self.sync_echoes(),
            "clock_24h" => {
                if let Some(ui) = self.ui() {
                    ui.set_time(SharedString::default());
                }
                self.tick();
            }
            "pill_weather" | "weather_auto_locate" => self.refresh_weather(false),
            "hardware_alerts" | "pill_privacy" => self.sync_hw_mode(),
            "quiet_mode" => self.refresh_controls(),
            "windows_notifications" => self.sync_windows_notices(),
            "lyrics_enabled" => {
                self.lyrics_for_track();
                self.sync_media();
            }
            "hide_fullscreen" => self.check_fullscreen(),
            "modules" => self.sync_hw_mode(),
            "pill_rings" | "ring_providers" | "limits_notify" => self.sync_limits(),
            "limits_interval_min" | "claude_refresh_login" => self.refresh_limits(),
            k if k.ends_with("_mode") => self.refresh_limits(),
            _ => {}
        }
        self.apply_settings();
        self.render_prefs(false);
    }

    fn prefs_toggle(&mut self, key: &str) {
        if key == "autostart" {
            let on = !(self.settings.start_with_windows || autostart_on());
            if test_dir().is_some() {
                super::test_action(&format!("ajustes iniciar com o windows {on}"));
            } else if !set_autostart(on) {
                self.prefs.status = "Não deu para mudar a inicialização com o Windows.".into();
            }
            self.save_setting("start_with_windows", json!(on));
            return;
        }
        if let Some(module) = key.strip_prefix("module:") {
            let mut modules: Vec<String> = self.settings.enabled_modules().into_iter().filter(|m| m != module).collect();
            if !self.settings.module_enabled(module) {
                modules.push(module.to_string());
            }
            // Mantém a ordem padrão das abas.
            modules.sort_by_key(|m| MODULES.iter().position(|(k, ..)| k == m).unwrap_or(usize::MAX));
            self.save_setting("modules", json!(modules.join(",")));
            return;
        }
        if let Some(provider) = key.strip_prefix("ring:") {
            let rings = self.settings.with_ring(provider, !self.settings.ring_enabled(provider));
            self.save_setting("ring_providers", json!(rings));
            return;
        }
        match self.settings.to_map().get(key) {
            Some(Value::Bool(on)) => {
                let on = !on;
                self.save_setting(key, json!(on));
            }
            _ => log::warn!("Ajuste desconhecido: {key}"),
        }
    }

    fn prefs_choose(&mut self, key: &str, index: i32) {
        let Some((_, value)) = usize::try_from(index).ok().and_then(|i| choices(key).into_iter().nth(i)) else { return };
        self.save_setting(&setting_key(key), value);
    }

    fn prefs_text(&mut self, key: &str, value: &str) {
        let mut map = self.settings.to_map();
        map.insert(key.to_string(), json!(value));
        self.settings = Settings::from_map(&map);
        if let Some(store) = self.store.as_ref() {
            let _ = store.set_setting(key, &json!(value));
        }
        // Atualiza as abas só quando parar de digitar.
        self.prefs.typing += 1;
        let seq = self.prefs.typing;
        let key = key.to_string();
        later(Duration::from_millis(900), move |app| {
            if app.prefs.typing != seq {
                return;
            }
            match key.as_str() {
                "market_symbols" => app.refresh_feed("market", true),
                "news_sources" => app.refresh_feed("news", true),
                _ => {}
            }
        });
    }

    fn prefs_secret(&mut self, key: &str, value: &str) {
        let name = key.strip_prefix("secret:").unwrap_or(key);
        let Some(store) = self.store.as_ref() else { return };
        self.prefs.status = match store.set_secret(name, value.trim()) {
            Ok(()) if value.trim().is_empty() => "Apagado.".into(),
            Ok(()) => "Salvo. Atualizando os limites…".into(),
            Err(e) => {
                log::warn!("Segredo {name}: {e}");
                "Não deu para salvar.".into()
            }
        };
        self.refresh_limits();
        self.render_prefs(false);
    }

    fn prefs_button(&mut self, key: &str) {
        match key {
            "update-check" => self.check_updates(true),
            "update-install" => self.install_update(),
            "lock-preview" => {
                self.close_settings();
                self.show_lock(false, true);
            }
            "open-data" => {
                let dir = paths::app_data_dir();
                let _ = self.run_action(crate::command::Action::Open {
                    kind: "folder".into(),
                    target: dir.display().to_string(),
                    label: "Dados do Ventude".into(),
                });
            }
            "recover-taskbar" => {
                if test_dir().is_some() {
                    super::test_action("ajustes restaurar barra");
                } else {
                    if self.settings.replace_taskbar {
                        self.save_setting("replace_taskbar", json!(false));
                    }
                    super::recover_taskbar();
                }
                self.prefs.status = "Barra do Windows de volta.".into();
                self.render_prefs(false);
            }
            "quit" => {
                if test_dir().is_some() {
                    super::test_action("ajustes sair");
                } else {
                    let _ = slint::quit_event_loop();
                }
            }
            _ => {}
        }
    }
}
