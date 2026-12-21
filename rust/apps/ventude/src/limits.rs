//! Agenda as consultas de limites, guarda o último valor (no banco) e avisa quando algo muda.
//!
//! Roda na thread da interface; cada consulta vai para uma thread própria e o resultado volta por
//! [`Limits::apply`]. Mesmas regras do `limits/manager.py`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde_json::Value;
use ventude_core::config::Settings;
use ventude_core::{Store, fmt};
use ventude_limits::model::{PROVIDERS, now};
use ventude_limits::{FetchContext, Report, Window};

/// Consulta local e barata (o servidor do Antigravity na própria máquina).
const LOCAL_INTERVAL: &[(&str, f64)] = &[("antigravity", 120.0)];
/// App local fechado: procura com menos frequência.
const IDLE_LOCAL_INTERVAL: f64 = 240.0;
const CACHE_TTL: f64 = 30.0 * 86400.0;
const THRESHOLDS: [f64; 2] = [80.0, 95.0];
const SAMPLE_EVERY: f64 = 240.0;
const HISTORY_DAYS: f64 = 8.0;
/// Segredos que algum provedor pode pedir (lidos na thread da interface, antes de consultar).
const SECRETS: &[&str] = &["claude_session", "codex_session", "cursor_cookie", "copilot_token", "grok_cookie"];

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Changed(String),
    Alert { provider: String, title: String, message: String },
}

/// O que uma consulta precisa levar para a thread de trabalho.
pub struct Job {
    pub provider: String,
    pub mode: String,
    pub home: PathBuf,
    pub secrets: HashMap<String, String>,
    pub previous: Option<Report>,
    pub claude_refresh: bool,
}

impl Job {
    /// Roda a consulta (fora da interface). Nunca falha: erro vira relatório "stale"/"error".
    pub fn run(self, http: &dyn ventude_limits::Http) -> Report {
        let secrets = self.secrets;
        let secret = move |name: &str| secrets.get(name).cloned().unwrap_or_default();
        let mut options = HashMap::new();
        options.insert("claude_refresh".to_string(), Value::Bool(self.claude_refresh));
        let ctx = FetchContext { mode: self.mode, home: self.home, secret: &secret, previous: self.previous.clone(), options, http };
        let fetched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ventude_limits::fetch(&self.provider, &ctx)));
        match fetched {
            Ok(Some(Ok(mut report))) => {
                if report.state == "ok" {
                    report.fetched_at = now();
                }
                report
            }
            Ok(Some(Err(e))) => failed(&self.provider, self.previous.as_ref(), &e.message),
            Ok(None) => Report::new(&self.provider, "off"),
            Err(_) => {
                log::error!("Consulta de limites ({}) falhou", self.provider);
                failed(&self.provider, self.previous.as_ref(), "Falha inesperada; veja o log do Ventude.")
            }
        }
    }
}

fn failed(provider: &str, previous: Option<&Report>, message: &str) -> Report {
    match previous {
        Some(prev) if !prev.windows.is_empty() => Report { state: "stale".into(), message: message.into(), ..prev.clone() },
        _ => Report { message: message.into(), ..Report::new(provider, "error") },
    }
}

#[derive(Default)]
pub struct Limits {
    pub reports: HashMap<String, Report>,
    last_attempt: HashMap<String, f64>,
    busy: HashSet<String>,
    notified: HashSet<(String, String, i64)>,
    sampled: HashMap<(String, String), (f64, f64)>,
    pruned: f64,
    pub home: PathBuf,
}

pub fn providers() -> impl Iterator<Item = &'static str> {
    PROVIDERS.iter().map(|(k, _)| *k)
}

impl Limits {
    /// Começa com o último valor guardado (marcado como "stale" até a primeira consulta).
    pub fn load(store: Option<&Store>, home: PathBuf) -> Self {
        let mut limits = Self { home, ..Default::default() };
        let now = now();
        for provider in providers() {
            let Some(cached) = store.and_then(|s| s.cache_get(&format!("limits:{provider}"), true).ok().flatten()) else { continue };
            let Ok(mut report) = serde_json::from_value::<Report>(cached) else { continue };
            if report.state == "ok" {
                report.state = "stale".into();
                report.message.clear();
            }
            for w in &report.windows {
                if let Some(r) = w.resets_at.filter(|r| *r > 0.0 && *r <= now) {
                    limits.notified.insert((provider.to_string(), w.key.clone(), r as i64));
                }
            }
            limits.reports.insert(provider.to_string(), report);
        }
        limits
    }

    pub fn report(&self, provider: &str, settings: &Settings) -> Report {
        if let Some(r) = self.reports.get(provider) {
            return r.clone();
        }
        if settings.provider_mode(provider) == "off" {
            return Report::new(provider, "off");
        }
        Report { message: "Consultando…".into(), ..Report::new(provider, "loading") }
    }

    pub fn busy(&self, provider: &str) -> bool {
        self.busy.contains(provider)
    }

    pub fn visible_reports(&self, settings: &Settings) -> Vec<Report> {
        providers().map(|p| self.report(p, settings)).filter(|r| r.state != "off").collect()
    }

    pub fn summary(&self, settings: &Settings) -> String {
        let now = now();
        let parts: Vec<String> = self
            .visible_reports(settings)
            .iter()
            .map(|r| match r.headline(now, &settings.pinned_limit(&r.provider)) {
                Some(w) => format!("{} {:.0}%", r.name(), w.used_at(now).unwrap_or(0.0)),
                None => format!("{} —", r.name()),
            })
            .collect();
        if parts.is_empty() { "Nenhuma IA ativa".into() } else { parts.join(" · ") }
    }

    /// A cada 30 s: renovações, consultas vencidas. Devolve os eventos e as consultas a fazer.
    pub fn tick(&mut self, settings: &Settings, store: Option<&Store>) -> (Vec<Event>, Vec<Job>) {
        let now = now();
        let mut events = Vec::new();
        let mut jobs = Vec::new();
        for provider in providers() {
            if settings.provider_mode(provider) == "off" {
                if self.reports.get(provider).is_none_or(|r| r.state != "off") {
                    self.reports.insert(provider.into(), Report::new(provider, "off"));
                    events.push(Event::Changed(provider.into()));
                }
                continue;
            }
            let (mut ev, renewed) = self.check_resets(provider, now, settings);
            events.append(&mut ev);
            let local = LOCAL_INTERVAL.iter().find(|(p, _)| *p == provider).map(|(_, i)| *i);
            let mut interval = local.unwrap_or(settings.limits_interval_min as f64 * 60.0);
            if local.is_some() && self.report(provider, settings).state != "ok" {
                interval = IDLE_LOCAL_INTERVAL;
            }
            if (renewed || now - self.last_attempt.get(provider).copied().unwrap_or(0.0) >= interval)
                && let Some(job) = self.refresh(provider, renewed, settings, store, &mut events)
            {
                jobs.push(job);
            }
        }
        (events, jobs)
    }

    /// Pede uma consulta. `None` quando não precisa (desligado, já consultando, cedo demais).
    pub fn refresh(&mut self, provider: &str, force: bool, settings: &Settings, store: Option<&Store>, events: &mut Vec<Event>) -> Option<Job> {
        let mode = settings.provider_mode(provider).to_string();
        let now = now();
        if self.busy.contains(provider) {
            return None;
        }
        if mode == "off" {
            self.reports.insert(provider.into(), Report::new(provider, "off"));
            events.push(Event::Changed(provider.into()));
            return None;
        }
        if !force && now - self.last_attempt.get(provider).copied().unwrap_or(0.0) < 15.0 {
            return None;
        }
        self.busy.insert(provider.into());
        self.last_attempt.insert(provider.into(), now);
        events.push(Event::Changed(provider.into()));
        let secrets = SECRETS.iter().filter_map(|n| store.and_then(|s| s.secret(n).ok()).filter(|v| !v.is_empty()).map(|v| (n.to_string(), v))).collect();
        Some(Job {
            provider: provider.into(),
            mode,
            home: self.home.clone(),
            secrets,
            previous: self.reports.get(provider).cloned(),
            claude_refresh: settings.claude_refresh_login,
        })
    }

    pub fn refresh_all(&mut self, settings: &Settings, store: Option<&Store>) -> (Vec<Event>, Vec<Job>) {
        let mut events = Vec::new();
        let jobs = providers().filter_map(|p| self.refresh(p, true, settings, store, &mut events)).collect();
        (events, jobs)
    }

    /// Resultado de uma consulta (de volta na thread da interface).
    pub fn apply(&mut self, report: Report, settings: &Settings, store: Option<&Store>) -> Vec<Event> {
        let provider = report.provider.clone();
        self.busy.remove(&provider);
        if settings.provider_mode(&provider) == "off" {
            return Vec::new();
        }
        let mut events = Vec::new();
        let old = self.reports.insert(provider.clone(), report.clone());
        if report.state == "ok" {
            events.extend(self.threshold_alerts(old.as_ref(), &report, settings));
            self.sample(&report, store);
        }
        if (!report.windows.is_empty() || matches!(report.state.as_str(), "setup" | "error"))
            && let (Some(store), Ok(value)) = (store, serde_json::to_value(&report))
        {
            let _ = store.cache_set(&format!("limits:{provider}"), &value, CACHE_TTL);
        }
        events.push(Event::Changed(provider));
        events
    }

    /// Guarda o uso de cada janela (no máximo a cada 4 min, ou quando muda) para o gráfico.
    fn sample(&mut self, report: &Report, store: Option<&Store>) {
        let Some(store) = store else { return };
        let now = now();
        for w in &report.windows {
            let Some(used) = w.used_at(now) else { continue };
            let key = (report.provider.clone(), w.key.clone());
            if let Some((t, u)) = self.sampled.get(&key)
                && now - t < SAMPLE_EVERY
                && (u - used).abs() < 0.5
            {
                continue;
            }
            self.sampled.insert(key, (now, used));
            let _ = store.add_sample(&report.provider, &w.key, now, used);
        }
        if now - self.pruned > 3600.0 {
            self.pruned = now;
            let _ = store.prune_samples(now - HISTORY_DAYS * 86400.0);
        }
    }

    /// Pontos (quando, % usado) do gráfico de uso; quem mostra é a página IAs dos Ajustes.
    #[allow(dead_code)]
    pub fn history(store: Option<&Store>, provider: &str, key: &str, seconds: f64) -> Vec<(f64, f64)> {
        store.and_then(|s| s.samples(provider, key, now() - seconds).ok()).unwrap_or_default()
    }

    fn alert(settings: &Settings, provider: &str, title: String, message: String) -> Option<Event> {
        settings.limits_notify.then(|| Event::Alert { provider: provider.into(), title, message })
    }

    fn threshold_alerts(&self, old: Option<&Report>, new: &Report, settings: &Settings) -> Vec<Event> {
        let Some(old) = old.filter(|o| !o.windows.is_empty()) else { return Vec::new() }; // primeira leitura
        let now = now();
        let mut out = Vec::new();
        for w in &new.windows {
            let was = old.windows.iter().find(|o| o.key == w.key).and_then(|o| o.used_at(now));
            let (Some(was), Some(used)) = (was, w.used_at(now)) else { continue };
            if THRESHOLDS.iter().any(|t| was < *t && *t <= used) {
                let when = fmt::resets_text(w.resets_at, now);
                let message = format!("{} chegou a {used:.0}%.{}", w.label, if when.is_empty() { String::new() } else { format!(" {when}.") });
                out.extend(Self::alert(settings, &new.provider, format!("{}: {used:.0}% usado", new.name()), message));
            }
        }
        out
    }

    /// Janelas que renovaram: avisa (se estavam acima de 50%) e pede uma consulta nova.
    fn check_resets(&mut self, provider: &str, now: f64, settings: &Settings) -> (Vec<Event>, bool) {
        let Some(report) = self.reports.get(provider) else { return (Vec::new(), false) };
        let mut events = Vec::new();
        let mut renewed = false;
        let windows: Vec<Window> = report.windows.clone();
        let name = report.name().to_string();
        for w in windows {
            let Some(resets) = w.resets_at.filter(|r| *r > 0.0 && *r <= now) else { continue };
            if !self.notified.insert((provider.into(), w.key.clone(), resets as i64)) {
                continue;
            }
            renewed = true;
            if w.used.unwrap_or(0.0) >= 50.0 {
                events.extend(Self::alert(settings, provider, format!("{name}: limite renovado"), format!("{} está livre de novo.", w.label)));
            }
        }
        if renewed {
            events.push(Event::Changed(provider.into()));
        }
        (events, renewed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings { antigravity_mode: "off".into(), grok_mode: "off".into(), ..Settings::default() }
    }

    fn store(name: &str) -> Store {
        let path = std::env::temp_dir().join(format!("ventude-limits-mgr-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Store::open(&path).unwrap()
    }

    fn ok(used: f64, resets: f64) -> Report {
        Report::ok("claude", vec![Window { resets_at: Some(resets), ..Window::new("session", "Sessão · 5h", Some(used)) }])
    }

    #[test]
    fn success_then_failure_keeps_last_values_and_cache() {
        let (s, db) = (settings(), store("stale"));
        let mut m = Limits::load(Some(&db), PathBuf::new());
        let mut ev = Vec::new();
        let job = m.refresh("claude", true, &s, Some(&db), &mut ev).unwrap();
        assert!(m.busy("claude") && job.provider == "claude");
        assert!(m.refresh("claude", true, &s, Some(&db), &mut ev).is_none()); // já consultando
        m.apply(Report { plan: "Pro".into(), fetched_at: now(), ..ok(40.0, now() + 3600.0) }, &s, Some(&db));
        assert_eq!(m.report("claude", &s).state, "ok");
        let stale = failed("claude", m.reports.get("claude"), "Sem conexão");
        assert_eq!((stale.state.as_str(), stale.message.as_str(), stale.windows[0].used), ("stale", "Sem conexão", Some(40.0)));
        assert_eq!(failed("claude", None, "bug").state, "error");
        assert_eq!(m.report("grok", &s).state, "off");
        // Reinício: o cache volta como "stale".
        let again = Limits::load(Some(&db), PathBuf::new());
        let restored = again.report("claude", &s);
        assert_eq!((restored.state.as_str(), restored.plan.as_str()), ("stale", "Pro"));
        assert!(again.summary(&s).contains("Claude 40%"));
        assert_eq!(Limits::history(Some(&db), "claude", "session", 3600.0).last().map(|p| p.1), Some(40.0));
    }

    #[test]
    fn threshold_and_reset_alerts() {
        let (s, db) = (settings(), store("alerts"));
        let mut m = Limits::load(Some(&db), PathBuf::new());
        let soon = now() + 3600.0;
        let first = m.apply(ok(70.0, soon), &s, Some(&db));
        assert!(!first.iter().any(|e| matches!(e, Event::Alert { .. }))); // primeira leitura nunca avisa
        let second = m.apply(ok(85.0, soon), &s, Some(&db));
        assert!(second.iter().any(|e| matches!(e, Event::Alert { title, .. } if title.contains("85%"))));
        m.reports.get_mut("claude").unwrap().windows[0].resets_at = Some(now() - 1.0);
        let (events, renewed) = m.check_resets("claude", now(), &s);
        assert!(renewed && events.iter().any(|e| matches!(e, Event::Alert { title, .. } if title.contains("renovado"))));
        let (events, renewed) = m.check_resets("claude", now(), &s);
        assert!(!renewed && events.is_empty()); // avisa uma vez só
    }

    #[test]
    fn mode_off_short_circuits() {
        let s = Settings { claude_mode: "off".into(), ..settings() };
        let mut m = Limits::default();
        let (events, jobs) = m.tick(&s, None);
        assert!(jobs.is_empty() && events.contains(&Event::Changed("claude".into())));
        assert!(m.visible_reports(&s).iter().all(|r| r.provider != "claude"));
    }
}
