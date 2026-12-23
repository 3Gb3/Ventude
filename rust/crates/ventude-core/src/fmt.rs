//! Datas, durações e tamanhos em português, curtos e legíveis (porta de `core/timefmt.py`).

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Timelike, Utc};
use serde_json::Value;

pub const WEEKDAYS: [&str; 7] = ["segunda", "terça", "quarta", "quinta", "sexta", "sábado", "domingo"];
pub const WEEKDAYS_SHORT: [&str; 7] = ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"];
pub const WEEKDAYS_LETTER: [&str; 7] = ["S", "T", "Q", "Q", "S", "S", "D"];
pub const MONTHS: [&str; 12] = [
    "janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro",
    "novembro", "dezembro",
];

pub fn month_short(month: u32) -> String {
    MONTHS[(month as usize).clamp(1, 12) - 1].chars().take(3).collect()
}

/// ISO 8601 (com Z, frações longas), epoch em s/ms ou `{"seconds": ...}` -> epoch em segundos.
pub fn parse_instant(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => {
            let n = n.as_f64()?;
            if n <= 0.0 {
                None
            } else if n > 1e11 {
                Some(n / 1000.0)
            } else {
                Some(n)
            }
        }
        Value::Object(map) => map.get("seconds").and_then(|s| match s {
            Value::String(t) => t.parse::<i64>().ok().and_then(|n| parse_instant(&Value::from(n))),
            other => parse_instant(other),
        }),
        Value::String(text) => parse_instant_str(text),
        _ => None,
    }
}

pub fn parse_instant_str(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().all(|c| c.is_ascii_digit() || c == '.') && text.chars().filter(|&c| c == '.').count() <= 1 {
        return parse_instant(&Value::from(text.parse::<f64>().ok()?));
    }
    let normalized = text.replace(['Z', 'z'], "+00:00");
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_micros()) / 1e6);
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%dT%H:%M%:z"] {
        if let Ok(dt) = DateTime::parse_from_str(&normalized, fmt) {
            return Some(dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_micros()) / 1e6);
        }
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(&normalized, fmt) {
            return Some(Utc.from_utc_datetime(&dt).timestamp() as f64);
        }
    }
    NaiveDate::parse_from_str(&normalized, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| Utc.from_utc_datetime(&dt).timestamp() as f64)
}

pub fn duration(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as i64;
    if seconds < 60 {
        return "menos de 1 min".into();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if hours < 24 {
        return if minutes > 0 { format!("{hours}h {minutes:02}min") } else { format!("{hours}h") };
    }
    let (days, hours) = (hours / 24, hours % 24);
    if hours > 0 { format!("{days}d {hours}h") } else { format!("{days}d") }
}

fn local(ts: f64) -> DateTime<Local> {
    Local.timestamp_opt(ts as i64, 0).single().unwrap_or_else(Local::now)
}

pub fn resets_text(resets_at: Option<f64>, now: f64) -> String {
    let Some(resets_at) = resets_at.filter(|r| *r > 0.0) else { return String::new() };
    let left = resets_at - now;
    if left <= 0.0 {
        return "Renovado".into();
    }
    if left < 36.0 * 3600.0 {
        return format!("Renova em {}", duration(left));
    }
    let moment = local(resets_at);
    format!(
        "Renova {}, {:02}:{:02}",
        WEEKDAYS_SHORT[moment.weekday().num_days_from_monday() as usize],
        moment.hour(),
        moment.minute()
    )
}

/// Versão curta para espaços pequenos: "2h 10min", "sex 14:00", "livre".
pub fn short_reset(resets_at: Option<f64>, now: f64) -> String {
    let text = resets_text(resets_at, now);
    if text == "Renovado" {
        return "livre".into();
    }
    let text = text.strip_prefix("Renova em ").or_else(|| text.strip_prefix("Renova ")).unwrap_or(&text);
    text.replace(',', "")
}

pub fn ago(ts: Option<f64>, now: f64) -> String {
    let Some(ts) = ts.filter(|t| *t > 0.0) else { return "nunca".into() };
    let delta = (now - ts).max(0.0);
    if delta < 60.0 {
        "agora mesmo".into()
    } else if delta < 3600.0 {
        format!("há {} min", (delta / 60.0) as i64)
    } else if delta < 86400.0 {
        format!("há {} h", (delta / 3600.0) as i64)
    } else {
        let days = (delta / 86400.0) as i64;
        if days == 1 { "ontem".into() } else { format!("há {days} dias") }
    }
}

pub fn long_date(day: NaiveDate) -> String {
    format!("{} de {}", day.day(), MONTHS[day.month0() as usize])
}

pub fn weekday_name(day: NaiveDate) -> String {
    let idx = day.weekday().num_days_from_monday() as usize;
    let mut name = capitalize(WEEKDAYS[idx]);
    if idx < 5 {
        name.push_str("-feira");
    }
    name
}

/// As 6 semanas (segunda a domingo) que mostram o mês de `day` num calendário.
pub fn month_grid(day: NaiveDate) -> Vec<NaiveDate> {
    let first = day - chrono::Duration::days(day.day0() as i64);
    let monday = first - chrono::Duration::days(first.weekday().num_days_from_monday() as i64);
    (0..42).map(|i| monday + chrono::Duration::days(i)).collect()
}

pub fn month_title(year: i32, month: u32) -> String {
    format!("{} {year}", capitalize(MONTHS[(month as usize).clamp(1, 12) - 1]))
}

pub fn clock(hour: u32, minute: u32, h24: bool) -> String {
    if h24 {
        return format!("{hour:02}:{minute:02}");
    }
    let h = if hour.is_multiple_of(12) { 12 } else { hour % 12 };
    format!("{h}:{minute:02} {}", if hour >= 12 { "PM" } else { "AM" })
}

pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Tamanho de arquivo como o Explorer: "0 bytes", "12 KB", "3,4 MB", "1,2 GB".
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return if bytes == 1 { "1 byte".into() } else { format!("{bytes} bytes") };
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if value >= 100.0 {
        format!("{value:.0}")
    } else if value >= 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    };
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_string() } else { text };
    format!("{} {}", text.replace('.', ","), UNITS[unit])
}

/// Data de modificação na lista do Explorador: "hoje 14:05", "ontem 09:12", "12/03/2025 18:40".
pub fn file_time(ts: f64, now: f64) -> String {
    if ts <= 0.0 {
        return String::new();
    }
    let moment = local(ts);
    let today = local(now).date_naive();
    let day = moment.date_naive();
    let hm = format!("{:02}:{:02}", moment.hour(), moment.minute());
    if day == today {
        format!("hoje {hm}")
    } else if Some(day) == today.pred_opt() {
        format!("ontem {hm}")
    } else {
        format!("{:02}/{:02}/{} {hm}", day.day(), day.month(), day.year())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_grid_starts_on_monday() {
        let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let grid = month_grid(d(2026, 12, 22)); // 1º de dezembro de 2026 é terça
        assert_eq!((grid.len(), grid[0], grid[1], grid[41]), (42, d(2026, 11, 30), d(2026, 12, 1), d(2027, 1, 10)));
        assert_eq!(month_grid(d(2027, 2, 28))[0], d(2027, 2, 1)); // mês que começa na segunda
    }

    #[test]
    fn durations_and_dates() {
        assert_eq!(duration(30.0), "menos de 1 min");
        assert_eq!(duration(5.0 * 60.0), "5 min");
        assert_eq!(duration(2.0 * 3600.0 + 5.0 * 60.0), "2h 05min");
        assert_eq!(duration(3.0 * 86400.0), "3d");
        assert_eq!(resets_text(Some(100.0), 200.0), "Renovado");
        assert_eq!(short_reset(Some(100.0), 200.0), "livre");
        assert_eq!(short_reset(Some(200.0 + 7200.0), 200.0), "2h");
        assert_eq!(ago(Some(0.0), 10.0), "nunca");
        assert_eq!(ago(Some(10.0), 10.0 + 86400.0 * 1.5), "ontem");
        let d = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        assert_eq!(long_date(d), "17 de dezembro");
        assert_eq!(weekday_name(d), "Quinta-feira");
        assert_eq!(month_title(2026, 3), "Março 2026");
        assert_eq!(clock(0, 5, false), "12:05 AM");
        assert_eq!(clock(13, 5, true), "13:05");
        assert_eq!(parse_instant_str("2026-01-01T00:00:00.123456789Z"), Some(1767225600.123456));
        assert_eq!(parse_instant(&serde_json::json!(1767225600000i64)), Some(1767225600.0));
        assert_eq!(parse_instant(&serde_json::json!({"seconds": "1767225600"})), Some(1767225600.0));
        assert_eq!(size(0), "0 bytes");
        assert_eq!(size(1536), "1,5 KB");
        assert_eq!(size(15 * 1024 * 1024 + 300_000), "15,3 MB");
    }
}
