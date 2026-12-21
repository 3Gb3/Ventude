//! Janelas de uso, relatório por provedor e o que um provedor recebe para consultar. Os nomes dos
//! campos são os mesmos do Python: o cache no banco continua legível pelos dois.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// state: ok | stale (mostrando o último valor) | setup (falta configurar) | error | off
pub const PROVIDERS: [(&str, &str); 6] =
    [("claude", "Claude"), ("antigravity", "Gemini"), ("grok", "Grok"), ("codex", "Codex"), ("cursor", "Cursor"), ("copilot", "Copilot")];

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Window {
    pub key: String,
    pub label: String,
    /// 0..100 (% usado).
    pub used: Option<f64>,
    /// Epoch (s).
    pub resets_at: Option<f64>,
    pub detail: String,
    /// Antigravity: família do modelo (Gemini, Claude, GPT, Outros).
    pub group: String,
    /// Duração da janela em segundos (5h, 7 dias...), se conhecida.
    pub period: Option<f64>,
}

impl Window {
    pub fn new(key: &str, label: &str, used: Option<f64>) -> Self {
        Self { key: key.into(), label: label.into(), used, ..Default::default() }
    }

    /// Uso considerando renovações que já passaram desde a última leitura.
    pub fn used_at(&self, now: f64) -> Option<f64> {
        if self.resets_at.is_some_and(|r| r > 0.0 && r <= now) {
            return Some(0.0);
        }
        self.used.map(|u| u.clamp(0.0, 100.0))
    }

    /// Segundos até chegar a 100% no ritmo atual, se isso acontecer antes de renovar.
    pub fn exhausts_in(&self, now: f64, history: &[(f64, f64)]) -> Option<f64> {
        let used = self.used_at(now)?;
        if !(5.0..100.0).contains(&used) {
            return None;
        }
        let left = self.resets_at.filter(|r| *r > 0.0).map(|r| r - now);
        if left.is_some_and(|l| l <= 0.0) {
            return None;
        }
        let mut rate = None; // % por segundo
        if let (Some(period), Some(left)) = (self.period, left) {
            let elapsed = period - left;
            if elapsed >= 600f64.max(period * 0.05) {
                rate = Some(used / elapsed);
            }
        }
        if rate.is_none() {
            let recent: Vec<_> = history.iter().filter(|(t, _)| now - t <= 3600.0).collect();
            if recent.len() >= 2 {
                let (first, last) = (recent[0], recent[recent.len() - 1]);
                if last.0 - first.0 >= 600.0 && last.1 > first.1 {
                    rate = Some((last.1 - first.1) / (last.0 - first.0));
                }
            }
        }
        let rate = rate.filter(|r| *r > 0.0)?;
        let seconds = (100.0 - used) / rate;
        if left.is_some_and(|l| seconds >= l) {
            return None;
        }
        (left.is_some() || seconds < 6.0 * 3600.0).then_some(seconds)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Report {
    pub provider: String,
    pub state: String,
    pub windows: Vec<Window>,
    pub plan: String,
    pub account: String,
    pub source: String,
    pub message: String,
    pub fetched_at: f64,
}

impl Report {
    pub fn new(provider: &str, state: &str) -> Self {
        Self { provider: provider.into(), state: state.into(), ..Default::default() }
    }

    pub fn ok(provider: &str, windows: Vec<Window>) -> Self {
        Self { windows, ..Self::new(provider, "ok") }
    }

    pub fn setup(provider: &str, message: &str) -> Self {
        Self { message: message.into(), ..Self::new(provider, "setup") }
    }

    pub fn name(&self) -> &str {
        PROVIDERS.iter().find(|(k, _)| *k == self.provider).map(|(_, n)| *n).unwrap_or(&self.provider)
    }

    pub fn has_data(&self) -> bool {
        !self.windows.is_empty() && matches!(self.state.as_str(), "ok" | "stale")
    }

    /// A janela que vai no anel: a fixada pelo usuário ou a mais apertada. No Antigravity o anel
    /// do "Gemini" segue só os modelos Gemini.
    pub fn headline(&self, now: f64, pinned: &str) -> Option<&Window> {
        let known: Vec<&Window> = self.windows.iter().filter(|w| w.used_at(now).is_some()).collect();
        if !pinned.is_empty()
            && let Some(w) = known.iter().find(|w| w.key == pinned) {
                return Some(w);
            }
        let mut pool = known.clone();
        if self.provider == "antigravity" {
            let gemini: Vec<&Window> = known.iter().copied().filter(|w| is_gemini(w)).collect();
            if !gemini.is_empty() {
                pool = gemini;
            }
        }
        // Mais usada; no empate, a que renova antes (como o max do Python: o primeiro vence).
        let mut best: Option<&Window> = None;
        for w in pool {
            let key = (w.used_at(now).unwrap_or(0.0), -(w.resets_at.unwrap_or(0.0)));
            match best {
                Some(b) if (b.used_at(now).unwrap_or(0.0), -(b.resets_at.unwrap_or(0.0))) >= key => {}
                _ => best = Some(w),
            }
        }
        best
    }
}

/// Falha esperada e explicável (mensagem já em português).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub message: String,
    /// Tenta de novo sozinho (rede, 429) ou só depois de o usuário agir (login vencido).
    pub transient: bool,
}

impl ProviderError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), transient: true }
    }

    pub fn permanent(message: impl Into<String>) -> Self {
        Self { message: message.into(), transient: false }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

pub type Fetched = Result<Report, ProviderError>;

/// O que um provedor precisa para consultar, sem tocar na interface.
pub struct FetchContext<'a> {
    pub mode: String,
    pub home: PathBuf,
    pub secret: &'a dyn Fn(&str) -> String,
    pub previous: Option<Report>,
    pub options: HashMap<String, Value>,
    pub http: &'a dyn crate::net::Http,
}

impl FetchContext<'_> {
    pub fn option_bool(&self, name: &str, default: bool) -> bool {
        self.options.get(name).and_then(Value::as_bool).unwrap_or(default)
    }
}

pub fn is_gemini(window: &Window) -> bool {
    window.group == "Gemini" || (window.group.is_empty() && window.label.to_lowercase().contains("gemini"))
}

pub fn severity(used: Option<f64>) -> &'static str {
    match used {
        None => "unknown",
        Some(u) if u >= 90.0 => "critical",
        Some(u) if u >= 70.0 => "warning",
        Some(_) => "normal",
    }
}

/// Busca em largura a primeira chave com um dos nomes dados (valor não vazio).
pub fn find_key<'a>(node: &'a Value, names: &[&str]) -> Option<&'a Value> {
    let mut queue = std::collections::VecDeque::from([node]);
    while let Some(current) = queue.pop_front() {
        match current {
            Value::Object(map) => {
                for name in names {
                    if let Some(v) = map.get(*name).filter(|v| !v.is_null() && v.as_str() != Some("")) {
                        return Some(v);
                    }
                }
                queue.extend(map.values());
            }
            Value::Array(items) => queue.extend(items.iter()),
            _ => {}
        }
    }
    None
}

/// Número de um valor JSON: número, texto com número ou {"val": ...} (algumas APIs).
pub fn as_float(value: &Value) -> Option<f64> {
    match value {
        Value::Object(map) => map.get("val").or_else(|| map.get("value")).and_then(as_float),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_resets_to_zero_after_renewal() {
        let w = Window { resets_at: Some(100.0), ..Window::new("session", "Sessão", Some(80.0)) };
        assert_eq!(w.used_at(50.0), Some(80.0));
        assert_eq!(w.used_at(150.0), Some(0.0));
    }

    #[test]
    fn headline_picks_tightest_and_prefers_gemini() {
        let r = Report::ok(
            "claude",
            vec![Window::new("a", "A", Some(10.0)), Window::new("b", "B", Some(70.0)), Window::new("c", "C", None)],
        );
        assert_eq!(r.headline(0.0, "").unwrap().key, "b");
        assert_eq!(r.headline(0.0, "a").unwrap().key, "a");
        let ag = Report::ok("antigravity", vec![Window::new("x", "Claude Opus", Some(95.0)), Window::new("y", "Gemini 3 Pro", Some(20.0))]);
        assert_eq!(ag.headline(0.0, "").unwrap().key, "y");
        // O mesmo JSON do Python (asdict) vai e volta.
        let json = serde_json::to_value(&ag).unwrap();
        assert_eq!(json["windows"][0]["resets_at"], Value::Null);
        assert_eq!(serde_json::from_value::<Report>(json).unwrap(), ag);
        let python = serde_json::json!({"provider": "claude", "state": "ok", "windows": [{"key": "k", "label": "L", "used": 5}]});
        assert_eq!(serde_json::from_value::<Report>(python).unwrap().windows[0].used, Some(5.0));
    }

    #[test]
    fn exhaustion_forecast() {
        // Metade da sessão de 5h passou com 60% usado: acaba em 6000 s, antes de renovar (9000 s).
        let w = Window { resets_at: Some(9000.0), period: Some(18000.0), ..Window::new("s", "S", Some(60.0)) };
        assert!((w.exhausts_in(0.0, &[]).unwrap() - 6000.0).abs() < 1.0);
        // Com 40%, só acabaria depois de renovar.
        let w = Window { used: Some(40.0), ..w };
        assert_eq!(w.exhausts_in(0.0, &[]), None);
        assert_eq!(Window::new("s", "S", Some(3.0)).exhausts_in(0.0, &[]), None);
        let hist = [(0.0, 10.0), (1200.0, 30.0)];
        let w = Window::new("s", "S", Some(30.0));
        assert!((w.exhausts_in(1200.0, &hist).unwrap() - 4200.0).abs() < 1.0);
    }

    #[test]
    fn json_helpers() {
        let v = serde_json::json!({"a": {"b": [{"c": ""}, {"c": 3}]}, "val": {"val": "12.5"}});
        assert_eq!(find_key(&v, &["c"]), Some(&serde_json::json!(3)));
        assert_eq!(as_float(&v["val"]), Some(12.5));
        assert_eq!(as_float(&Value::Bool(true)), None);
        assert_eq!(severity(Some(91.0)), "critical");
    }
}
