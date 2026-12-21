//! Ajustes do Ventude, tipados. Mesmas chaves, padrões e limites de `ventude/core/config.py`: as
//! duas versões leem e gravam a mesma tabela `settings` do `ventude.db` (chave -> JSON).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::store::{Result, Store};

/// Módulos (abas): (chave, nome, ícone). "home" e "settings" estão sempre ligados.
pub const MODULES: &[(&str, &str, &str)] = &[
    ("home", "Início", "home"),
    ("limits", "IAs", "gauge"),
    ("hardware", "Sistema", "cpu"),
    ("audio", "Áudio", "volume"),
    ("shortcuts", "Atalhos", "apps"),
    ("shelf", "Estante", "inbox"),
    ("agenda", "Agenda", "calendar"),
    ("tasks", "Tarefas", "check-square"),
    ("weather", "Clima", "sun"),
    ("market", "Mercado", "chart"),
    ("news", "Notícias", "news"),
    ("settings", "Ajustes", "settings"),
];
pub const ALWAYS_ON: &[&str] = &["home", "settings"];
pub const DEFAULT_MODULES: &str = "limits,hardware,audio,shortcuts,shelf,agenda,tasks,weather,market,news";
/// 5: Sistema/Áudio · 6: Shell 2.0 · 7: Shell 3.0 · 8: dedupe · 9: some em tela cheia
pub const LAYOUT_VERSION: i64 = 9;
pub const DEFAULT_SYMBOLS: &str = "^BVSP:Ibovespa,BRL=X:Dólar,BTC-USD:Bitcoin,PETR4.SA:Petrobras,VALE3.SA:Vale,AAPL:Apple";
pub const DEFAULT_NEWS: &str = "G1,BBC Brasil,Tecnoblog";
pub const ANIMATION_SPEEDS: &[(&str, i64)] = &[("nenhuma", 0), ("rapida", 170), ("normal", 260), ("suave", 380)];
pub const DOCK_MODES: &[&str] = &["esquivar", "sempre", "oculta"];
/// Opções prontas do "Bloquear depois de".
pub const LOCK_PRESETS_MIN: &[i64] = &[1, 2, 3, 5, 10, 15, 30, 60];
pub const LOCK_MAX_MIN: i64 = 24 * 60;
pub const METRIC_KEYS: &[&str] = &["cpu", "gpu", "gpu_temp", "ram", "net_down", "net_up", "ping", "battery"];

/// Converte entre o tipo do campo e o JSON do banco, com as mesmas regras do Python
/// (`type(default)(value)`; booleano aceita "1"/"true").
trait Field: Sized {
    fn to_json(&self) -> Value;
    fn from_json(value: &Value) -> Option<Self>;
}

impl Field for bool {
    fn to_json(&self) -> Value {
        Value::Bool(*self)
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Bool(b) => *b,
            Value::String(s) => matches!(s.to_lowercase().as_str(), "1" | "true"),
            Value::Number(n) => n.to_string() == "1",
            _ => false,
        })
    }
}

impl Field for i64 {
    fn to_json(&self) -> Value {
        Value::from(*self)
    }

    fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
            Value::Bool(b) => Some(*b as i64),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    }
}

impl Field for String {
    fn to_json(&self) -> Value {
        Value::String(self.clone())
    }

    fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(if *b { "True" } else { "False" }.into()),
            _ => None,
        }
    }
}

macro_rules! settings {
    ($( $(#[$doc:meta])* $name:ident : $ty:ty = $default:expr, )*) => {
        /// Todos os ajustes. Os nomes são as chaves do banco.
        #[derive(Clone, Debug, PartialEq)]
        pub struct Settings {
            $( $(#[$doc])* pub $name: $ty, )*
        }

        impl Default for Settings {
            fn default() -> Self {
                Self { $( $name: <$ty>::from($default), )* }
            }
        }

        impl Settings {
            /// Chave -> JSON, como o Python grava (`json.dumps` de cada campo).
            pub fn to_map(&self) -> BTreeMap<String, Value> {
                let mut map = BTreeMap::new();
                $( map.insert(stringify!($name).to_string(), Field::to_json(&self.$name)); )*
                map
            }

            fn read(&mut self, data: &BTreeMap<String, Value>) {
                $(
                    if let Some(value) = data.get(stringify!($name)).and_then(<$ty as Field>::from_json) {
                        self.$name = value;
                    }
                )*
            }

            /// Nomes de todos os campos, na ordem do Python.
            pub const KEYS: &'static [&'static str] = &[ $( stringify!($name), )* ];
        }
    };
}

settings! {
    monitor_index: i64 = 0,
    collapse_delay_ms: i64 = 500,
    animation: String = "normal",
    clock_24h: bool = true,
    island_position_json: String = "",
    weather_city_json: String = "",
    start_with_windows: bool = false,
    hotkey_enabled: bool = true,
    hover_open: bool = true,
    /// Some em jogos/vídeos em tela cheia (janela maximizada não conta).
    hide_fullscreen: bool = true,
    modules: String = DEFAULT_MODULES,
    pill_rings: bool = true,
    limits_notify: bool = true,
    limits_interval_min: i64 = 5,
    /// auto | code | web | off
    claude_mode: String = "auto",
    /// Renova o token vencido do Claude Code.
    claude_refresh_login: bool = true,
    /// auto | off
    antigravity_mode: String = "auto",
    /// auto | cli | web | off
    grok_mode: String = "auto",
    codex_mode: String = "off",
    cursor_mode: String = "off",
    copilot_mode: String = "off",
    /// IAs com anel na ilha e no Início.
    ring_providers: String = "claude,antigravity,grok",
    pill_weather: bool = true,
    /// Sem cidade escolhida, estima pelo IP.
    weather_auto_locate: bool = true,
    /// {"provedor": "chave da janela"} mostrada no anel.
    pinned_limits_json: String = "",
    /// spotify | any
    media_source: String = "spotify",
    hover_delay_ms: i64 = 0,
    /// Passar o mouse nos anéis/clima abre direto nessas abas (clique sempre abre).
    zone_open: bool = false,
    /// Linha de andamento da música na ilha fechada.
    pill_progress: bool = true,
    /// Avisos na própria ilha (senão, na bandeja).
    island_toasts: bool = true,
    /// Mostra a música nova quando a faixa troca com a ilha fechada.
    toast_music: bool = true,
    /// Lembra 10 e 5 min antes dos compromissos com horário.
    agenda_reminders: bool = true,
    /// O atalho global abre a barra de comandos.
    hotkey_command: bool = true,
    /// ["cpu", "ram", ...]: métricas ao vivo na pílula fechada.
    pinned_metrics_json: String = "",
    /// Avisa de GPU/CPU acima de 85 °C e RAM acima de 92%.
    hardware_alerts: bool = true,
    /// Pontinhos de microfone (laranja) e câmera (verde) em uso.
    pill_privacy: bool = true,
    /// O que você copia (Ctrl + C) vai para a Estante.
    clipboard_history: bool = true,
    /// Letra sincronizada (lrclib.net) no player do Início.
    lyrics_enabled: bool = true,
    /// Esconde a barra do Windows e mostra a Doca.
    replace_taskbar: bool = false,
    /// Tecla Windows e Win + S abrem a busca do Ventude.
    replace_start_menu: bool = false,
    /// Pastas e "Mostrar na pasta" abrem no explorador do Ventude.
    own_explorer: bool = true,
    /// esquivar | sempre | oculta
    dock_mode: String = "esquivar",
    /// Hora nos outros monitores (Eco).
    island_echo: bool = true,
    /// Win + A abre Controles na ilha.
    hotkey_controls: bool = true,
    /// Win + 1..9 e Win + Shift + 1..9 acionam a Doca.
    hotkey_dock_numbers: bool = true,
    /// Silêncio: só deixa passar timer, agenda e limite >= 95%.
    quiet_mode: bool = false,
    /// Comando executado por "Agente aqui".
    agent_command: String = "claude",
    /// Legado (usado na migração v6 -> v7).
    taskbar_autohide: bool = false,
    /// Legado.
    taskbar_align: String = "center",
    /// Legado.
    taskbar_weather: bool = true,
    /// Uma Doca em cada monitor.
    taskbar_all_monitors: bool = true,
    /// Legado.
    shell_glass: bool = true,
    /// "Até logo!": escurece as telas antes de desligar, reiniciar...
    power_animation: bool = true,
    /// "Bom dia!" ao ligar o PC.
    shell_greeting: bool = true,
    /// Legado.
    start_view: String = "category",
    /// Data na ilha fechada.
    pill_date: bool = true,
    /// Tela de bloqueio do Ventude depois de N min parado (0 = nunca).
    lock_after_min: i64 = 5,
    /// Mexer na tela de bloqueio bloqueia o Windows (pede a senha).
    lock_require_password: bool = true,
    /// Tecla Windows 3 vezes seguidas esconde/mostra a ilha.
    win_triple_hide: bool = true,
    /// Notificações dos outros apps (Windows) na tela de Notificações.
    windows_notifications: bool = true,
    market_symbols: String = DEFAULT_SYMBOLS,
    news_sources: String = DEFAULT_NEWS,
    layout_version: i64 = 3,
}

fn one_of(value: &mut String, allowed: &[&str], fallback: &str) {
    if !allowed.contains(&value.as_str()) {
        *value = fallback.to_string();
    }
}

fn split_list(text: &str) -> impl Iterator<Item = &str> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty())
}

impl Settings {
    /// Lê do mapa do banco aplicando os limites e as opções válidas (igual a `Settings.from_dict`).
    pub fn from_map(data: &BTreeMap<String, Value>) -> Self {
        let mut s = Self::default();
        s.read(data);
        s.monitor_index = s.monitor_index.max(0);
        s.collapse_delay_ms = s.collapse_delay_ms.clamp(0, 10_000);
        s.limits_interval_min = s.limits_interval_min.clamp(2, 60);
        s.hover_delay_ms = s.hover_delay_ms.clamp(0, 2000);
        s.lock_after_min = s.lock_after_min.clamp(0, LOCK_MAX_MIN);
        one_of(&mut s.media_source, &["spotify", "any"], "spotify");
        let speeds: Vec<&str> = ANIMATION_SPEEDS.iter().map(|(k, _)| *k).collect();
        one_of(&mut s.animation, &speeds, "normal");
        one_of(&mut s.claude_mode, &["auto", "code", "web", "off"], "auto");
        one_of(&mut s.antigravity_mode, &["auto", "off"], "auto");
        one_of(&mut s.grok_mode, &["auto", "cli", "web", "off"], "auto");
        for mode in [&mut s.codex_mode, &mut s.cursor_mode, &mut s.copilot_mode] {
            one_of(mode, &["auto", "off"], "off");
        }
        one_of(&mut s.dock_mode, DOCK_MODES, "esquivar");
        if s.agent_command.trim().is_empty() {
            s.agent_command = "claude".into();
        }
        one_of(&mut s.taskbar_align, &["center", "left"], "center");
        one_of(&mut s.start_view, &["category", "grid", "list"], "category");
        let stored = data.get("layout_version").and_then(i64::from_json).unwrap_or(0);
        if stored < 3 {
            // Versões antigas tinham outro tamanho de ilha e uma IA própria.
            s.layout_version = 3;
            s.modules = DEFAULT_MODULES.into();
        }
        s
    }

    pub fn animation_ms(&self) -> i64 {
        ANIMATION_SPEEDS.iter().find(|(k, _)| *k == self.animation).map(|(_, v)| *v).unwrap_or(260)
    }

    pub fn enabled_modules(&self) -> BTreeSet<String> {
        split_list(&self.modules).map(str::to_string).collect()
    }

    pub fn module_enabled(&self, module: &str) -> bool {
        ALWAYS_ON.contains(&module) || split_list(&self.modules).any(|m| m == module)
    }

    pub fn provider_mode(&self, provider: &str) -> &str {
        match provider {
            "claude" => &self.claude_mode,
            "antigravity" => &self.antigravity_mode,
            "grok" => &self.grok_mode,
            "codex" => &self.codex_mode,
            "cursor" => &self.cursor_mode,
            "copilot" => &self.copilot_mode,
            _ => "off",
        }
    }

    /// A IA tem anel na ilha e no Início (e está ligada).
    pub fn ring_enabled(&self, provider: &str) -> bool {
        split_list(&self.ring_providers).any(|p| p == provider) && self.provider_mode(provider) != "off"
    }

    /// Novo `ring_providers` com o anel ligado ou desligado.
    pub fn with_ring(&self, provider: &str, on: bool) -> String {
        let mut rings: Vec<&str> = split_list(&self.ring_providers).filter(|p| *p != provider).collect();
        if on {
            rings.push(provider);
        }
        rings.join(",")
    }

    pub fn pinned_limits(&self) -> BTreeMap<String, String> {
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&self.pinned_limits_json) else { return BTreeMap::new() };
        data.into_iter()
            .filter_map(|(k, v)| {
                let v = match v {
                    Value::String(s) => s,
                    Value::Null | Value::Bool(false) => return None,
                    other => other.to_string(),
                };
                (!v.is_empty()).then_some((k, v))
            })
            .collect()
    }

    pub fn pinned_limit(&self, provider: &str) -> String {
        self.pinned_limits().remove(provider).unwrap_or_default()
    }

    /// Novo `pinned_limits_json` com a janela fixada (ou solta, se `key` vazio).
    pub fn with_pinned(&self, provider: &str, key: &str) -> String {
        let mut pins = self.pinned_limits();
        if key.is_empty() {
            pins.remove(provider);
        } else {
            pins.insert(provider.to_string(), key.to_string());
        }
        if pins.is_empty() { String::new() } else { serde_json::to_string(&pins).unwrap_or_default() }
    }

    /// Métricas fixadas na pílula, na ordem em que foram fixadas.
    pub fn pinned_metrics(&self) -> Vec<String> {
        let Ok(Value::Array(data)) = serde_json::from_str::<Value>(&self.pinned_metrics_json) else { return Vec::new() };
        let mut out: Vec<String> = Vec::new();
        for item in data {
            if let Value::String(m) = item
                && METRIC_KEYS.contains(&m.as_str())
                && !out.contains(&m)
            {
                out.push(m);
            }
        }
        out
    }

    /// Novo `pinned_metrics_json` com a métrica fixada (ou solta).
    pub fn with_metric(&self, metric: &str, on: bool) -> String {
        let mut metrics: Vec<String> = self.pinned_metrics().into_iter().filter(|m| m != metric).collect();
        if on && METRIC_KEYS.contains(&metric) {
            metrics.push(metric.to_string());
        }
        if metrics.is_empty() { String::new() } else { serde_json::to_string(&metrics).unwrap_or_default() }
    }
}

impl Store {
    pub fn load_settings(&self) -> Result<Settings> {
        Ok(Settings::from_map(&self.settings()?))
    }

    /// Grava todos os campos (como o Python faz).
    pub fn store_settings(&self, settings: &Settings) -> Result<()> {
        self.save_settings(&settings.to_map())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> BTreeMap<String, Value> {
        value.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    #[test]
    fn defaults_and_old_layout() {
        let s = Settings::from_map(&BTreeMap::new());
        assert_eq!(s, Settings::default());
        assert_eq!(s.layout_version, 3);
        assert_eq!(s.animation_ms(), 260);
        assert!(s.module_enabled("home") && s.module_enabled("news"));
        assert_eq!(Settings::KEYS.len(), s.to_map().len());

        // Layout antigo volta aos módulos padrão.
        let s = Settings::from_map(&map(json!({"modules": "home", "layout_version": 2})));
        assert_eq!(s.modules, DEFAULT_MODULES);
        let s = Settings::from_map(&map(json!({"modules": "home,news", "layout_version": 9})));
        assert_eq!(s.modules, "home,news");
        assert!(!s.module_enabled("limits"));
    }

    #[test]
    fn coercion_and_limits() {
        let s = Settings::from_map(&map(json!({
            "layout_version": 9,
            "clock_24h": "false",
            "hover_open": 1,
            "collapse_delay_ms": 99999,
            "limits_interval_min": "1",
            "hover_delay_ms": 12.7,
            "animation": "turbo",
            "claude_mode": "web",
            "grok_mode": "nada",
            "codex_mode": "auto",
            "cursor_mode": "x",
            "dock_mode": "oculta",
            "agent_command": "  ",
            "monitor_index": -3,
            "lock_after_min": 99999,
            "media_source": "any",
        })));
        assert!(!s.clock_24h);
        assert!(s.hover_open);
        assert_eq!(s.collapse_delay_ms, 10_000);
        assert_eq!(s.limits_interval_min, 2);
        assert_eq!(s.hover_delay_ms, 12);
        assert_eq!(s.animation, "normal");
        assert_eq!((s.claude_mode.as_str(), s.grok_mode.as_str()), ("web", "auto"));
        assert_eq!((s.codex_mode.as_str(), s.cursor_mode.as_str()), ("auto", "off"));
        assert_eq!(s.dock_mode, "oculta");
        assert_eq!(s.agent_command, "claude");
        assert_eq!(s.monitor_index, 0);
        assert_eq!(s.lock_after_min, LOCK_MAX_MIN);
        assert_eq!(s.media_source, "any");
    }

    #[test]
    fn rings_pins_and_metrics() {
        let mut s = Settings::default();
        assert!(s.ring_enabled("claude") && !s.ring_enabled("codex"));
        s.codex_mode = "auto".into();
        s.ring_providers = s.with_ring("codex", true);
        assert!(s.ring_enabled("codex"));
        s.ring_providers = s.with_ring("claude", false);
        assert_eq!(s.ring_providers, "antigravity,grok,codex");

        s.pinned_limits_json = s.with_pinned("claude", "seven_day");
        assert_eq!(s.pinned_limit("claude"), "seven_day");
        s.pinned_limits_json = s.with_pinned("claude", "");
        assert_eq!(s.pinned_limits_json, "");
        s.pinned_limits_json = r#"{"grok": "week", "x": null}"#.into();
        assert_eq!(s.pinned_limits().len(), 1);

        s.pinned_metrics_json = r#"["ram", "cpu", "ram", "bogus"]"#.into();
        assert_eq!(s.pinned_metrics(), ["ram", "cpu"]);
        s.pinned_metrics_json = s.with_metric("ram", false);
        assert_eq!(s.pinned_metrics(), ["cpu"]);
        s.pinned_metrics_json = s.with_metric("cpu", false);
        assert_eq!(s.pinned_metrics_json, "");
    }

    #[test]
    fn round_trip_through_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("ventude.db")).unwrap();
        let mut s = store.load_settings().unwrap();
        s.layout_version = LAYOUT_VERSION;
        s.clock_24h = false;
        s.dock_mode = "sempre".into();
        s.lock_after_min = 15;
        store.store_settings(&s).unwrap();
        assert_eq!(store.load_settings().unwrap(), s);
        // Gravado como o Python grava: JSON de cada campo.
        assert_eq!(store.setting("clock_24h").unwrap(), Some(json!(false)));
        assert_eq!(store.setting("dock_mode").unwrap(), Some(json!("sempre")));
    }
}
