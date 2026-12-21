//! Limites do Cursor (uso incluído no plano, por ciclo de cobrança).
//!
//! Fontes, em ordem:
//! 1. Cursor instalado: lê o login que o próprio Cursor guarda no PC
//!    (`%APPDATA%\Cursor\User\globalStorage\state.vscdb`, somente leitura).
//! 2. cursor.com: com o cookie `WorkosCursorSessionToken` (ou o "Copiar como cURL") colado em Ajustes.
//!
//! O Grok, o Claude e os outros modelos usados dentro do Cursor contam aqui, no limite do Cursor,
//! e não no da conta de cada IA.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Local, TimeZone};
use serde_json::Value;

use crate::model::{FetchContext, Fetched, ProviderError, Report, Window, as_float, now};
use crate::net::{Http, Request};
use crate::time::parse_instant;
use crate::web::{jwt_claims, parse_pasted};

pub const SUMMARY_URL: &str = "https://cursor.com/api/usage-summary";
pub const USAGE_URL: &str = "https://cursor.com/api/usage";
const SETUP_HINT: &str = "Abra o Cursor logado neste PC ou cole o cookie do cursor.com em Ajustes.";
pub const COOKIE: &str = "WorkosCursorSessionToken";
const KEYS: [&str; 3] = ["cursorAuth/accessToken", "cursorAuth/cachedEmail", "cursorAuth/stripeMembershipType"];

pub fn state_paths(home: &Path) -> Vec<PathBuf> {
    let tail = Path::new("Cursor").join("User").join("globalStorage").join("state.vscdb");
    let mut paths = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        paths.push(PathBuf::from(appdata).join(&tail));
    }
    paths.push(home.join("AppData").join("Roaming").join(&tail));
    paths.push(home.join(".config").join(&tail));
    let mut unique = Vec::new();
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

fn read_db(path: &Path) -> rusqlite::Result<HashMap<String, String>> {
    let con = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    con.busy_timeout(std::time::Duration::from_secs(2))?;
    let mut stmt = con.prepare("SELECT key, value FROM ItemTable WHERE key IN (?1, ?2, ?3)")?;
    let rows = stmt.query_map(KEYS, |row| {
        let key: String = row.get(0)?;
        let value = match row.get_ref(1)? {
            rusqlite::types::ValueRef::Text(t) | rusqlite::types::ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
            rusqlite::types::ValueRef::Integer(i) => i.to_string(),
            rusqlite::types::ValueRef::Real(r) => r.to_string(),
            rusqlite::types::ValueRef::Null => String::new(),
        };
        Ok((key, value.trim().trim_matches('"').to_string()))
    })?;
    rows.collect()
}

fn read_items(path: &Path) -> Option<HashMap<String, String>> {
    if let Ok(items) = read_db(path) {
        return Some(items);
    }
    // O Cursor aberto pode travar o arquivo: lê uma cópia.
    let folder = std::env::temp_dir().join(format!("ventude-cursor-{}", std::process::id()));
    std::fs::create_dir_all(&folder).ok()?;
    let copy = folder.join("state.vscdb");
    let result = (|| {
        std::fs::copy(path, &copy).ok()?;
        for extra in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{}{extra}", path.display()));
            if side.exists() {
                let _ = std::fs::copy(&side, PathBuf::from(format!("{}{extra}", copy.display())));
            }
        }
        read_db(&copy).ok()
    })();
    let _ = std::fs::remove_dir_all(&folder);
    result
}

/// (token, e-mail, plano) do Cursor instalado.
pub fn read_login(home: &Path) -> Option<(String, String, String)> {
    for path in state_paths(home) {
        if !path.exists() {
            continue;
        }
        let Some(items) = read_items(&path) else {
            log::debug!("Não deu para ler {}", path.display());
            continue;
        };
        let token = items.get(KEYS[0]).cloned().unwrap_or_default();
        if !token.is_empty() {
            let get = |k: &str| items.get(k).cloned().unwrap_or_default();
            return Some((token, get(KEYS[1]), get(KEYS[2])));
        }
    }
    None
}

pub use crate::net::encode as percent_encode;

/// Cookie que o cursor.com espera: `<id do usuário>::<token>`.
pub fn session_cookie(token: &str) -> Result<String, ProviderError> {
    let sub = jwt_claims(token).get("sub").and_then(Value::as_str).unwrap_or("").to_string();
    let user = sub.rsplit('|').next().unwrap_or("");
    if user.is_empty() {
        return Err(ProviderError::new("O login do Cursor tem um formato inesperado. Entre de novo no Cursor."));
    }
    Ok(format!("{COOKIE}={}", percent_encode(&format!("{user}::{token}"))))
}

fn money(cents: f64) -> String {
    format!("US$ {:.2}", cents / 100.0).replace('.', ",")
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

pub fn parse_summary(data: &Value) -> Vec<Window> {
    if !data.is_object() {
        return Vec::new();
    }
    let reset = data.get("billingCycleEnd").and_then(parse_instant);
    let start = data.get("billingCycleStart").and_then(parse_instant);
    let period = match (reset, start) {
        (Some(r), Some(s)) if r > s => r - s,
        _ => 30.0 * 86400.0,
    };
    let Some(individual) = data.get("individualUsage").filter(|v| v.is_object()) else { return Vec::new() };
    let mut windows = Vec::new();
    for (name, key, label) in [("plan", "plan", "Plano · ciclo"), ("onDemand", "on_demand", "Uso extra · ciclo")] {
        let Some(block) = individual.get(name).filter(|b| b.is_object()) else { continue };
        if block.get("enabled") == Some(&Value::Bool(false)) {
            continue;
        }
        let used = block.get("used").and_then(as_float);
        let limit = block.get("limit").and_then(as_float).filter(|l| *l != 0.0);
        let (Some(used), Some(limit)) = (used, limit) else { continue };
        let detail = format!("{} de {}", money(used), money(limit));
        let pct = round1((used / limit * 100.0).clamp(0.0, 100.0));
        windows.push(Window { resets_at: reset, detail, period: Some(period), ..Window::new(key, label, Some(pct)) });
    }
    windows
}

fn next_month(start: f64) -> Option<f64> {
    let moment = Local.timestamp_opt(start as i64, 0).single()?;
    let (year, month) = if moment.month() == 12 { (moment.year() + 1, 1) } else { (moment.year(), moment.month() + 1) };
    let next = moment.with_day(1)?.with_year(year)?.with_month(month)?.with_day(moment.day().min(28))?;
    Some(next.timestamp() as f64)
}

/// Formato antigo: requisições rápidas por modelo no mês.
pub fn parse_requests(data: &Value) -> Vec<Window> {
    let Some(map) = data.as_object() else { return Vec::new() };
    let reset = map.get("startOfMonth").and_then(parse_instant).and_then(next_month);
    let mut windows = Vec::new();
    for (model, block) in map {
        if !block.is_object() {
            continue;
        }
        let used = block.get("numRequests").and_then(as_float);
        let limit = block.get("maxRequestUsage").and_then(as_float).filter(|l| *l != 0.0);
        let (Some(used), Some(limit)) = (used, limit) else { continue };
        let label = if model == "gpt-4" { "Requisições rápidas".to_string() } else { format!("{model} · requisições") };
        let detail = format!("{used:.0} de {limit:.0} no mês");
        let pct = round1((used / limit * 100.0).min(100.0));
        windows.push(Window { resets_at: reset, detail, period: Some(30.0 * 86400.0), ..Window::new(&format!("requests:{model}"), &label, Some(pct)) });
    }
    windows
}

fn title(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            let lower = word.to_lowercase();
            let mut chars = lower.chars();
            chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
        })
        .collect::<Vec<String>>()
        .join(" ")
}

fn query(http: &dyn Http, cookie: &str, user_agent: &str, source: &str, plan: &str, email: &str) -> Fetched {
    let request = |url: String| {
        let mut req = Request::get(url)
            .browser()
            .header("Cookie", cookie)
            .header("Origin", "https://cursor.com")
            .header("Referer", "https://cursor.com/dashboard")
            .timeout(15);
        if !user_agent.is_empty() {
            req = req.header("User-Agent", user_agent);
        }
        req
    };
    let mut plan = plan.to_string();
    let mut windows = Vec::new();
    match http.json(&request(SUMMARY_URL.into())) {
        Ok(summary) => {
            windows = parse_summary(&summary);
            if plan.is_empty() {
                plan = summary.get("membershipType").and_then(Value::as_str).unwrap_or("").to_string();
            }
        }
        Err(e) => {
            log::info!("cursor.com (resumo) respondeu {}: {}", e.status, e.body.chars().take(200).collect::<String>());
            if matches!(e.status, 401 | 403) && !e.challenge() {
                return Err(ProviderError::permanent("O cursor.com recusou o login. Entre de novo no Cursor ou cole um cookie novo."));
            }
            if e.challenge() {
                return Err(ProviderError::new("O cursor.com barrou a leitura (Cloudflare). Tento de novo depois."));
            }
        }
    }
    if windows.is_empty() {
        let value = cookie.split_once('=').map(|(_, v)| v).unwrap_or(cookie);
        let user = value.split("%3A%3A").next().unwrap_or("");
        let data = http.json(&request(format!("{USAGE_URL}?user={user}"))).map_err(|e| ProviderError::new(format!("Sem resposta do cursor.com agora ({e}).")))?;
        windows = parse_requests(&data);
    }
    if windows.is_empty() {
        return Err(ProviderError::permanent("O Cursor não informou limites para esta conta."));
    }
    Ok(Report { plan: title(&plan.replace('_', " ")), account: email.into(), source: source.into(), ..Report::ok("cursor", windows) })
}

pub fn fetch(ctx: &FetchContext) -> Fetched {
    if ctx.mode == "off" {
        return Ok(Report::new("cursor", "off"));
    }
    fetch_with(ctx, read_login(&ctx.home))
}

fn fetch_with(ctx: &FetchContext, login: Option<(String, String, String)>) -> Fetched {
    let pasted = (ctx.secret)("cursor_cookie");
    if let Some((token, email, plan)) = login {
        let expires = jwt_claims(&token).get("exp").and_then(as_float);
        let result = if expires.is_some_and(|e| e != 0.0 && e < now()) {
            Err(ProviderError::new("O login do Cursor expirou. Abra o Cursor para renovar."))
        } else {
            session_cookie(&token).and_then(|cookie| query(ctx.http, &cookie, "", "Cursor", &plan, &email))
        };
        match result {
            Ok(report) => return Ok(report),
            Err(e) if pasted.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    if !pasted.is_empty() {
        let info = parse_pasted(&pasted);
        let mut value = info.cookie_value(COOKIE);
        if value.is_empty() {
            value = pasted.trim().trim_matches(['\'', '"']).to_string();
        }
        if value.contains("::") {
            value = percent_encode(&value);
        }
        if !value.contains("%3A%3A") {
            return Err(ProviderError::permanent(format!("Não achei o cookie {COOKIE} no que foi colado.")));
        }
        return query(ctx.http, &format!("{COOKIE}={value}"), &info.user_agent, "cursor.com", "", "");
    }
    Ok(Report::setup("cursor", SETUP_HINT))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::testing::{Fake, ctx, home, jwt};

    fn make_state(path: &Path, token: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let con = rusqlite::Connection::open(path).unwrap();
        con.execute_batch("CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)").unwrap();
        for (k, v) in [(KEYS[0], token), (KEYS[1], "ana@example.com"), (KEYS[2], "pro")] {
            con.execute("INSERT INTO ItemTable VALUES (?1, ?2)", [k, v]).unwrap();
        }
    }

    #[test]
    fn reads_local_login_and_summary() {
        let home = home("cursor-local");
        let token = jwt(&json!({"sub": "auth0|user_123", "exp": now() + 3600.0}));
        let db = home.join("AppData/Roaming/Cursor/User/globalStorage/state.vscdb");
        make_state(&db, &token);
        let items = read_items(&db).unwrap();
        assert_eq!(items[KEYS[0]], token);
        assert_eq!(items[KEYS[1]], "ana@example.com");
        let cookie = session_cookie(&token).unwrap();
        assert_eq!(cookie, format!("WorkosCursorSessionToken=user_123%3A%3A{}", percent_encode(&token)));
        let seen = Mutex::new(Vec::new());
        let http = Fake::new(|req: &Request| {
            seen.lock().unwrap().push(req.header_value("Cookie").unwrap_or("").to_string());
            Ok(json!({
                "billingCycleEnd": "2030-01-01T00:00:00Z",
                "membershipType": "pro",
                "individualUsage": {
                    "plan": {"enabled": true, "used": 1500, "limit": 2000},
                    "onDemand": {"enabled": false, "used": 0, "limit": null},
                },
            }))
        });
        let report = query(&http, &cookie, "", "Cursor", "pro", "ana@example.com").unwrap();
        assert_eq!((report.state.as_str(), report.plan.as_str(), report.account.as_str()), ("ok", "Pro", "ana@example.com"));
        assert_eq!(seen.lock().unwrap()[0], cookie);
        let plan = &report.windows[0];
        assert_eq!((plan.key.as_str(), plan.used, plan.detail.as_str()), ("plan", Some(75.0), "US$ 15,00 de US$ 20,00"));
        assert_eq!(report.windows.len(), 1); // uso extra desligado não aparece
    }

    #[test]
    fn old_request_format_and_pasted_cookie() {
        let home = home("cursor-web");
        let http = Fake::new(|req: &Request| {
            if req.url == SUMMARY_URL {
                return Ok(json!({}));
            }
            assert!(req.url.ends_with("?user=user_9"));
            Ok(json!({"gpt-4": {"numRequests": 125, "maxRequestUsage": 500}, "startOfMonth": "2030-01-05T00:00:00Z"}))
        });
        let report = query(&http, "WorkosCursorSessionToken=user_9%3A%3Aabc", "", "cursor.com", "", "").unwrap();
        assert_eq!(report.source, "cursor.com");
        assert_eq!((report.windows[0].label.as_str(), report.windows[0].used), ("Requisições rápidas", Some(25.0)));
        assert!(report.windows[0].resets_at.is_some());
        let report = fetch_with(&ctx(&home, "auto", &[("cursor_cookie", "WorkosCursorSessionToken=user_9%3A%3Aabc")], &http), None).unwrap();
        assert_eq!(report.source, "cursor.com");
        let err = fetch_with(&ctx(&home, "auto", &[("cursor_cookie", "foo=bar")], &http), None).unwrap_err();
        assert!(err.message.contains(COOKIE));
        assert_eq!(fetch_with(&ctx(&home, "auto", &[], &http), None).unwrap().state, "setup");
    }
}
