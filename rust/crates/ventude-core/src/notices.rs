//! Central de notificações do Ventude: guarda os avisos (ilha, bandeja, lembretes) para ver depois.
//!
//! Lista curta (os 60 mais novos) salva no meta `notifications_json`, no mesmo formato do Python,
//! então sobrevive a reiniciar e a trocar de versão. Música e volume não entram: são passageiros.

use serde::{Deserialize, Serialize};

pub const MAX_ITEMS: usize = 60;
/// O mesmo aviso chegando pela ilha e pela bandeja conta uma vez só.
pub const DEDUPE_S: f64 = 8.0;
pub const META_KEY: &str = "notifications_json";
const SKIP_KINDS: &[&str] = &["music", "volume", "tool"];

/// Grupo (o "app" de cada aviso na tela de Notificações): tipo, rótulo e ícone.
pub const GROUPS: &[(&str, &str, &str)] = &[
    ("limits", "Limites das IAs", "gauge"),
    ("agenda", "Agenda", "calendar"),
    ("timer", "Timer e Foco", "clock"),
    ("hardware", "Sistema", "cpu"),
    ("tool", "Ferramentas", "pipette"),
    ("error", "Ventude", "alert"),
    ("alert", "Ventude", "alert"),
    ("info", "Ventude", "bell"),
];

pub fn group_of(kind: &str) -> (&'static str, &'static str) {
    let (_, label, icon) = GROUPS.iter().find(|(k, ..)| *k == kind).unwrap_or(&GROUPS[GROUPS.len() - 1]);
    (label, icon)
}

/// Tipo do aviso a partir do ícone do toast da ilha (o Rust só guarda o ícone).
pub fn kind_for_icon(icon: &str) -> &'static str {
    match icon {
        "gauge" | "spark" => "limits",
        "calendar" => "agenda",
        "clock" | "timer" | "focus" => "timer",
        "cpu" | "gpu" | "thermo" | "memory" | "battery" => "hardware",
        "music" | "play" | "pause" => "music",
        "volume" | "volume-x" | "mic" | "mic-off" => "volume",
        "check" | "copy" | "pipette" | "coffee" | "night" => "tool",
        "alert" | "warn" => "alert",
        _ => "info",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default)]
    pub color: String,
    /// Segundos desde 1970 (time.time() do Python).
    #[serde(default)]
    pub at: f64,
    #[serde(default)]
    pub read: bool,
}

fn default_kind() -> String {
    "info".into()
}

fn default_icon() -> String {
    "bell".into()
}

#[derive(Debug, Default, Clone)]
pub struct Notices {
    pub items: Vec<Notice>,
    next_id: i64,
}

impl Notices {
    /// Lê o JSON salvo (lixo ou formato antigo vira lista vazia, sem quebrar).
    pub fn from_json(text: &str) -> Self {
        let raw: Vec<serde_json::Value> = serde_json::from_str(text).unwrap_or_default();
        let mut items: Vec<Notice> = raw.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
        if items.len() > MAX_ITEMS {
            items.drain(..items.len() - MAX_ITEMS);
        }
        let next_id = items.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        Self { items, next_id }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.items).unwrap_or_else(|_| "[]".into())
    }

    pub fn unread(&self) -> usize {
        self.items.iter().filter(|n| !n.read).count()
    }

    pub fn newest_first(&self) -> Vec<&Notice> {
        let mut out: Vec<&Notice> = self.items.iter().collect();
        out.sort_by(|a, b| b.at.total_cmp(&a.at).then(b.id.cmp(&a.id)));
        out
    }

    /// Guarda um aviso. `None` quando não entra (vazio, passageiro ou repetido há pouco).
    pub fn add(&mut self, title: &str, text: &str, kind: &str, icon: &str, color: &str, now: f64) -> Option<&Notice> {
        let (title, text) = (title.trim(), text.trim());
        if title.is_empty() || SKIP_KINDS.contains(&kind) {
            return None;
        }
        if self.items.iter().any(|old| old.title == title && old.text == text && now - old.at < DEDUPE_S) {
            return None;
        }
        let icon = if icon.is_empty() { group_of(kind).1 } else { icon };
        let notice = Notice {
            id: self.next_id.max(1),
            title: title.into(),
            text: text.into(),
            kind: kind.into(),
            icon: icon.into(),
            color: color.into(),
            at: now,
            read: false,
        };
        self.next_id = notice.id + 1;
        self.items.push(notice);
        if self.items.len() > MAX_ITEMS {
            let keep: Vec<Notice> = self.newest_first().into_iter().take(MAX_ITEMS).cloned().collect();
            self.items = keep;
        }
        self.items.iter().find(|n| n.id == self.next_id - 1)
    }

    pub fn dismiss(&mut self, id: i64) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.id != id);
        self.items.len() != before
    }

    /// Tira todos do mesmo grupo (ex.: "Ventude" junta info, erro e alerta).
    pub fn dismiss_group(&mut self, kind: &str) -> bool {
        let label = group_of(kind).0;
        let before = self.items.len();
        self.items.retain(|n| group_of(&n.kind).0 != label);
        self.items.len() != before
    }

    pub fn clear(&mut self) -> bool {
        let had = !self.items.is_empty();
        self.items.clear();
        had
    }

    pub fn mark_all_read(&mut self) -> bool {
        let mut changed = false;
        for n in &mut self.items {
            changed |= !n.read;
            n.read = true;
        }
        changed
    }
}

/// "agora", "há 5 min", "há 2 h", "ontem", "3 dias".
pub fn when_text(at: f64, now: f64) -> String {
    let secs = (now - at).max(0.0);
    if secs < 60.0 {
        "agora".into()
    } else if secs < 3600.0 {
        format!("há {} min", (secs / 60.0) as i64)
    } else if secs < 86_400.0 {
        format!("há {} h", (secs / 3600.0) as i64)
    } else if secs < 2.0 * 86_400.0 {
        "ontem".into()
    } else {
        format!("{} dias", (secs / 86_400.0) as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_dedupes_and_skips() {
        let mut c = Notices::default();
        assert!(c.add("Claude em 80%", "Janela de 5 h", "limits", "", "", 100.0).is_some());
        assert!(c.add("Claude em 80%", "Janela de 5 h", "limits", "", "", 104.0).is_none(), "repetido em 8 s");
        assert!(c.add("Claude em 80%", "Janela de 5 h", "limits", "", "", 120.0).is_some());
        assert!(c.add("Tocando agora", "", "music", "", "", 130.0).is_none());
        assert!(c.add("   ", "", "info", "", "", 130.0).is_none());
        assert_eq!(c.items[0].icon, "gauge");
        assert_eq!(c.unread(), 2);
        assert!(c.mark_all_read());
        assert_eq!(c.unread(), 0);
    }

    #[test]
    fn keeps_newest_and_round_trips() {
        let mut c = Notices::default();
        for i in 0..70 {
            c.add(&format!("aviso {i}"), "", "info", "", "", i as f64 * 10.0);
        }
        assert_eq!(c.items.len(), MAX_ITEMS);
        assert_eq!(c.newest_first()[0].title, "aviso 69");
        let back = Notices::from_json(&c.to_json());
        assert_eq!(back.items, c.items);
        let mut back = back;
        let id = back.add("novo", "", "agenda", "", "", 9999.0).unwrap().id;
        assert!(id > c.items.iter().map(|n| n.id).max().unwrap());
        assert!(Notices::from_json("lixo").items.is_empty());
        // formato do Python (campos a mais ou faltando)
        let py = r#"[{"id": 3, "title": "Timer", "text": "", "kind": "timer", "icon": "clock", "color": "", "at": 1.5, "read": false, "extra": 1}, {"id": 4, "title": "Só título"}]"#;
        let c = Notices::from_json(py);
        assert_eq!(c.items.len(), 2);
        assert_eq!(c.items[1].kind, "info");
    }

    #[test]
    fn groups() {
        let mut c = Notices::default();
        c.add("a", "", "error", "", "", 1.0);
        c.add("b", "", "info", "", "", 2.0);
        c.add("c", "", "agenda", "", "", 3.0);
        assert!(c.dismiss_group("alert"), "Ventude junta erro, alerta e info");
        assert_eq!(c.items.len(), 1);
        assert_eq!(group_of("nada"), ("Ventude", "bell"));
        assert_eq!(kind_for_icon("calendar"), "agenda");
        assert_eq!(when_text(0.0, 30.0), "agora");
        assert_eq!(when_text(0.0, 600.0), "há 10 min");
        assert_eq!(when_text(0.0, 7200.0), "há 2 h");
        assert_eq!(when_text(0.0, 90_000.0), "ontem");
    }
}
