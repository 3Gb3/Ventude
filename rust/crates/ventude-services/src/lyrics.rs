//! Letra sincronizada da música tocando, pelo lrclib.net (base aberta e gratuita, sem chave).
//! Busca em segundo plano quando a faixa troca e guarda no cache do banco (30 dias; "sem letra",
//! 1 dia). Envia só título, artista, álbum e duração.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use ventude_core::Store;
use ventude_limits::net::{Http, Request, url};

const API: &str = "https://lrclib.net/api";
pub const FOUND_TTL: f64 = 30.0 * 86400.0;
pub const MISSING_TTL: f64 = 86400.0;

static LRC_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(\d{1,3}):(\d{1,2}(?:[.:]\d{1,3})?)\]").expect("regex"));

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lyrics {
    /// (segundo, verso), em ordem.
    pub lines: Vec<(f64, String)>,
    pub plain: String,
    pub instrumental: bool,
}

impl Lyrics {
    pub fn synced(&self) -> bool {
        !self.lines.is_empty()
    }

    /// (verso atual, próximo verso) no segundo `position`.
    pub fn at(&self, position: f64) -> (&str, &str) {
        if self.lines.is_empty() {
            return ("", "");
        }
        let index = self.lines.partition_point(|(t, _)| *t <= position + 0.15);
        if index == 0 {
            return ("", &self.lines[0].1);
        }
        let current = &self.lines[index - 1].1;
        let upcoming = self.lines.get(index).map(|(_, v)| v.as_str()).unwrap_or("");
        (current, upcoming)
    }

    /// Texto curto para o player: "♪ verso", "♪ …" ou "♪ Instrumental" ("" sem letra sincronizada).
    pub fn line_at(&self, position: f64) -> String {
        if self.instrumental && !self.synced() {
            return "♪ Instrumental".into();
        }
        if !self.synced() {
            return String::new();
        }
        let (current, _) = self.at(position);
        if current.is_empty() { "♪ …".into() } else { format!("♪ {current}") }
    }
}

/// "[01:02.50] verso" -> [(62.5, "verso")]. Aceita vários tempos na mesma linha.
pub fn parse_lrc(text: &str) -> Vec<(f64, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let stamps: Vec<_> = LRC_LINE.captures_iter(raw).collect();
        let Some(last) = stamps.last() else { continue };
        let verse = raw[last.get(0).map_or(0, |m| m.end())..].trim().to_string();
        for stamp in &stamps {
            let minutes: f64 = stamp[1].parse().unwrap_or(0.0);
            let seconds: f64 = stamp[2].replace(':', ".").parse().unwrap_or(0.0);
            out.push((minutes * 60.0 + seconds, verse.clone()));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

pub fn from_json(data: &Value) -> Option<Lyrics> {
    let obj = data.as_object()?;
    let text = |k: &str| obj.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let lines = parse_lrc(&text("syncedLyrics"));
    let plain = text("plainLyrics");
    let instrumental = obj.get("instrumental").and_then(Value::as_bool).unwrap_or(false);
    if lines.is_empty() && plain.is_empty() && !instrumental {
        return None;
    }
    Some(Lyrics { lines, plain, instrumental })
}

pub fn cache_key(title: &str, artist: &str) -> String {
    format!("lyrics:{}|{}", artist.trim().to_lowercase(), title.trim().to_lowercase())
}

/// O que o cache sabe: `Some(Some(letra))`, `Some(None)` (já sabemos que não tem) ou `None` (buscar).
pub fn cached(store: &Store, title: &str, artist: &str) -> Option<Option<Lyrics>> {
    let value = store.cache_get(&cache_key(title, artist), false).ok().flatten()?;
    Some(from_json(&value))
}

/// Letra da faixa (`None` se o lrclib não tiver). Rede: chame fora da interface.
pub fn fetch(http: &dyn Http, title: &str, artist: &str, album: &str, duration: f64) -> Result<Option<(Lyrics, Value)>, String> {
    if duration > 0.0 {
        let mut params = vec![("track_name", title.to_string()), ("artist_name", artist.to_string())];
        if !album.is_empty() {
            params.push(("album_name", album.to_string()));
        }
        params.push(("duration", format!("{}", duration.round() as i64)));
        match http.json(&Request::get(url(&format!("{API}/get"), &params)).timeout(8)) {
            Ok(data) => {
                if let Some(found) = from_json(&data) {
                    return Ok(Some((found, data)));
                }
            }
            Err(e) if e.status == 0 || e.status == 404 => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    let results = match http.json(&Request::get(url(&format!("{API}/search"), &[("track_name", title.to_string()), ("artist_name", artist.to_string())])).timeout(8)) {
        Ok(v) => v,
        Err(e) if e.status == 404 => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut candidates: Vec<Value> = results.as_array().cloned().unwrap_or_default().into_iter().filter(Value::is_object).collect();
    if duration > 0.0 {
        // Prefere a versão com a mesma duração (ao vivo, remix...).
        let gap = |r: &Value| (r.get("duration").and_then(Value::as_f64).unwrap_or(0.0) - duration).abs();
        candidates.sort_by(|a, b| gap(a).total_cmp(&gap(b)));
    }
    let has_synced = |r: &&Value| r.get("syncedLyrics").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let pick = candidates.iter().find(has_synced).or(candidates.first()).cloned();
    Ok(pick.and_then(|data| from_json(&data).map(|l| (l, data))))
}

/// Guarda o resultado (letra por 30 dias; "não tem" por 1 dia).
pub fn remember(store: &Store, title: &str, artist: &str, found: Option<&Value>) {
    let key = cache_key(title, artist);
    let _ = match found {
        Some(data) => {
            let slim = json!({
                "syncedLyrics": data.get("syncedLyrics").cloned().unwrap_or(Value::Null),
                "plainLyrics": data.get("plainLyrics").cloned().unwrap_or(Value::Null),
                "instrumental": data.get("instrumental").cloned().unwrap_or(Value::Bool(false)),
            });
            store.cache_set(&key, &slim, FOUND_TTL)
        }
        None => store.cache_set(&key, &Value::String(String::new()), MISSING_TTL),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use ventude_limits::net::NetError;

    struct Fake(Value);
    impl Http for Fake {
        fn send(&self, req: &Request) -> Result<Vec<u8>, NetError> {
            if req.url.contains("/get?") {
                return Err(NetError { status: 404, ..NetError::new("não achou") });
            }
            Ok(serde_json::to_vec(&self.0).unwrap())
        }
    }

    #[test]
    fn parses_and_follows_position() {
        let lines = parse_lrc("[00:01.00] Um\n[00:05.50][01:00.00] Dois\nsem tempo\n[00:10:25] Três");
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[1], (5.5, "Dois".into()));
        assert_eq!(lines[2], (10.25, "Três".into()));
        let l = Lyrics { lines, ..Default::default() };
        assert_eq!(l.at(0.2), ("", "Um"));
        assert_eq!(l.at(6.0), ("Dois", "Três"));
        assert_eq!(l.line_at(6.0), "♪ Dois");
        assert_eq!(l.line_at(0.0), "♪ …");
        let instrumental = Lyrics { instrumental: true, ..Default::default() };
        assert_eq!(instrumental.line_at(3.0), "♪ Instrumental");
        assert_eq!(cache_key(" Song ", "Band"), "lyrics:band|song");
    }

    #[test]
    fn search_prefers_synced_with_same_duration() {
        let http = Fake(json!([
            {"duration": 300.0, "plainLyrics": "longa", "syncedLyrics": "[00:01.00] longa"},
            {"duration": 181.0, "plainLyrics": "certa", "syncedLyrics": "[00:01.00] certa"},
            {"duration": 180.0, "plainLyrics": "sem tempo"}
        ]));
        let (found, _) = fetch(&http, "Música", "Banda", "", 180.0).unwrap().unwrap();
        assert_eq!(found.lines[0].1, "certa");
        let empty = Fake(json!([]));
        assert!(fetch(&empty, "Nada", "Ninguém", "", 0.0).unwrap().is_none());
    }
}
