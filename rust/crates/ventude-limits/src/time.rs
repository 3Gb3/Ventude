//! Instantes nas respostas: ISO 8601 (com Z, frações longas), epoch em s/ms, texto com número ou
//! protobuf Timestamp {"seconds": ...} -> epoch em segundos.

use chrono::{DateTime, NaiveDateTime};
use serde_json::Value;

/// "3h 05min", "2d 4h", "12 min" (igual ao `timefmt.duration` do Python).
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

pub fn parse_instant(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => from_number(n.as_f64()?),
        Value::Object(map) => map.get("seconds").and_then(|s| match s {
            Value::String(t) => t.parse::<f64>().ok().and_then(from_number),
            other => other.as_f64().and_then(from_number),
        }),
        Value::String(s) => parse_text(s),
        _ => None,
    }
}

fn from_number(number: f64) -> Option<f64> {
    if number <= 0.0 {
        return None;
    }
    Some(if number > 1e11 { number / 1000.0 } else { number })
}

pub fn parse_text(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return text.parse::<f64>().ok().and_then(from_number);
    }
    let normalized = text.replace(['z', 'Z'], "+00:00").replacen(' ', "T", 1);
    if let Ok(moment) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(moment.timestamp() as f64 + moment.timestamp_subsec_nanos() as f64 / 1e9);
    }
    // Sem fuso: UTC.
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(&normalized, format) {
            let utc = naive.and_utc();
            return Some(utc.timestamp() as f64 + utc.timestamp_subsec_nanos() as f64 / 1e9);
        }
    }
    // Só a data (ex.: "2030-02-01"): meia-noite UTC, como o fromisoformat do Python.
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&normalized, "%Y-%m-%d") {
        return Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp() as f64);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn instants() {
        let t = parse_instant(&json!("2025-11-04T04:59:59.943648+00:00")).unwrap();
        assert!((t - 1762232399.943648).abs() < 1e-3);
        assert_eq!(parse_instant(&json!("2025-11-04T04:59:59Z")), Some(1762232399.0));
        assert!((parse_instant(&json!("2025-11-04T04:59:59.123456789Z")).unwrap() - 1762232399.123).abs() < 1e-3);
        assert_eq!(parse_instant(&json!("2025-11-04T04:59:59")), Some(1762232399.0));
        assert_eq!(parse_instant(&json!(1762232399000u64)), Some(1762232399.0));
        assert_eq!(parse_instant(&json!("1762232399")), Some(1762232399.0));
        assert_eq!(parse_instant(&json!({"seconds": "1762232399"})), Some(1762232399.0));
        assert_eq!(parse_instant(&json!(null)), None);
        assert_eq!(parse_instant(&json!("")), None);
        assert_eq!(parse_instant(&json!(0)), None);
        assert_eq!(parse_instant(&json!("amanhã")), None);
    }
}
