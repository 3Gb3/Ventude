//! Limites do Codex / ChatGPT (janela de 5h e semanal do plano).
//!
//! Fontes, em ordem:
//! 1. Codex CLI: lê o login de `~/.codex/auth.json` (somente leitura) e consulta o mesmo endpoint
//!    que o Codex usa para mostrar o uso do plano.
//! 2. chatgpt.com: com o "Copiar como cURL" (ou o cookie) colado em Ajustes, pega o token da
//!    sessão do site e consulta o mesmo endpoint.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::{FetchContext, Fetched, ProviderError, Report, Window, as_float, find_key, now};
use crate::net::{Http, Request};
use crate::time::{duration, parse_instant};
use crate::web::{jwt_claims, parse_pasted};

pub const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub const SESSION_URL: &str = "https://chatgpt.com/api/auth/session";
const SETUP_HINT: &str = "Faça login no Codex (comando codex) ou cole o cURL do chatgpt.com em Ajustes.";
const PLANS: [(&str, &str); 5] = [("plus", "Plus"), ("pro", "Pro"), ("team", "Team"), ("business", "Business"), ("enterprise", "Enterprise")];

pub fn auth_path(home: &Path) -> PathBuf {
    match std::env::var_os("CODEX_HOME") {
        Some(base) if !base.is_empty() => PathBuf::from(base).join("auth.json"),
        _ => home.join(".codex").join("auth.json"),
    }
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// (access_token, account_id) do Codex CLI.
pub fn read_login(home: &Path) -> Option<(String, String)> {
    let data: Value = serde_json::from_str(&std::fs::read_to_string(auth_path(home)).ok()?).ok()?;
    let tokens = data.get("tokens")?.as_object()?;
    let token = text(tokens.get("access_token"));
    if token.is_empty() {
        return None;
    }
    let mut account = text(tokens.get("account_id"));
    if account.is_empty() {
        let claims = jwt_claims(&text(tokens.get("id_token")));
        account = text(claims.get("https://api.openai.com/auth").and_then(|a| a.get("chatgpt_account_id")));
    }
    Some((token, account))
}

fn window_name(seconds: Option<f64>) -> (String, String) {
    match seconds {
        Some(s) if s != 0.0 && (s - 5.0 * 3600.0).abs() <= 600.0 => ("session".into(), "Sessão · 5h".into()),
        Some(s) if s != 0.0 && (s - 7.0 * 86400.0).abs() <= 3600.0 => ("weekly".into(), "Semana".into()),
        Some(s) if s != 0.0 => (format!("window_{}", s as i64), format!("Janela de {}", duration(s).replace(" 00min", ""))),
        _ => ("window".into(), "Limite".into()),
    }
}

fn capitalize(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut chars = lower.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub fn parse_usage(data: &Value, now: f64) -> Result<(Vec<Window>, String), ProviderError> {
    if !data.is_object() {
        return Err(ProviderError::new("Resposta inesperada do ChatGPT."));
    }
    let limits = data.get("rate_limit").filter(|v| v.is_object()).unwrap_or(data);
    let mut windows: Vec<Window> = Vec::new();
    for name in ["primary_window", "secondary_window", "primary", "secondary"] {
        let Some(block) = limits.get(name).filter(|b| b.is_object()) else { continue };
        let Some(used) = block.get("used_percent").and_then(as_float) else { continue };
        let mut seconds = block.get("limit_window_seconds").and_then(as_float);
        if seconds.is_none() {
            seconds = block.get("window_minutes").and_then(as_float).filter(|m| *m != 0.0).map(|m| m * 60.0);
        }
        let truthy = |key: &str| block.get(key).filter(|v| !v.is_null() && v.as_str() != Some("") && v.as_f64() != Some(0.0));
        let mut reset = truthy("reset_at").or_else(|| truthy("resets_at")).and_then(parse_instant);
        let after = truthy("reset_after_seconds").or_else(|| truthy("resets_in_seconds")).and_then(as_float);
        if reset.is_none() {
            reset = after.map(|a| now + a);
        }
        let (mut key, label) = window_name(seconds);
        if windows.iter().any(|w| w.key == key) {
            key = format!("{key}_{name}");
        }
        let used = (used.clamp(0.0, 100.0) * 10.0).round() / 10.0;
        windows.push(Window { resets_at: reset, period: seconds, ..Window::new(&key, &label, Some(used)) });
    }
    let plan = find_key(data, &["plan_type"]).map(|v| text(Some(v))).unwrap_or_default();
    let pretty = PLANS.iter().find(|(k, _)| *k == plan.to_lowercase()).map(|(_, v)| v.to_string()).unwrap_or_else(|| capitalize(&plan));
    Ok((windows, pretty))
}

fn query(http: &dyn Http, token: &str, account: &str, browser: bool) -> Fetched {
    let mut req = Request::get(USAGE_URL).browser().header("Authorization", format!("Bearer {token}")).header("Accept", "application/json").timeout(15);
    if !account.is_empty() {
        req = req.header("ChatGPT-Account-Id", account);
    }
    let data = http.json(&req).map_err(|e| {
        log::info!("chatgpt.com (uso) respondeu {}: {}", e.status, e.body.chars().take(200).collect::<String>());
        if e.challenge() {
            ProviderError::new("O chatgpt.com barrou a leitura (Cloudflare). Tente de novo mais tarde.")
        } else if matches!(e.status, 401 | 403) {
            let hint = if browser { "Cole um cURL novo do chatgpt.com em Ajustes." } else { "Abra o Codex e faça login." };
            ProviderError::permanent(format!("O login do ChatGPT expirou ou foi recusado. {hint}"))
        } else {
            ProviderError::new(format!("Sem conexão com o chatgpt.com ({e})."))
        }
    })?;
    let (windows, plan) = parse_usage(&data, now())?;
    if windows.is_empty() {
        return Err(ProviderError::permanent("O ChatGPT não informou limites do Codex para esta conta."));
    }
    Ok(Report { plan, source: if browser { "chatgpt.com" } else { "Codex CLI" }.into(), ..Report::ok("codex", windows) })
}

fn from_web(http: &dyn Http, raw: &str) -> Fetched {
    let pasted = parse_pasted(raw);
    let auth = pasted.headers.get("authorization").cloned().unwrap_or_default();
    let mut token = if auth.to_lowercase().starts_with("bearer ") { auth[7..].trim().to_string() } else { String::new() };
    let mut account = pasted.headers.get("chatgpt-account-id").cloned().unwrap_or_default();
    if token.is_empty() {
        if pasted.cookie.is_empty() {
            return Err(ProviderError::permanent("Não achei o cookie do chatgpt.com no que foi colado."));
        }
        let mut req = Request::get(SESSION_URL).browser().header("Cookie", pasted.cookie.clone()).header("Referer", "https://chatgpt.com/").timeout(15);
        if !pasted.user_agent.is_empty() {
            req = req.header("User-Agent", pasted.user_agent.clone());
        }
        let session = http.json(&req).map_err(|e| ProviderError::new(format!("O chatgpt.com não devolveu a sessão ({e}).")))?;
        token = text(session.get("accessToken"));
        if account.is_empty() {
            account = text(session.get("account").and_then(|a| a.get("id")));
        }
        if token.is_empty() {
            return Err(ProviderError::new("O cookie do chatgpt.com não tem login. Copie de novo com a conta aberta."));
        }
    }
    query(http, &token, &account, true)
}

pub fn fetch(ctx: &FetchContext) -> Fetched {
    if ctx.mode == "off" {
        return Ok(Report::new("codex", "off"));
    }
    let pasted = (ctx.secret)("codex_session");
    if let Some((token, account)) = read_login(&ctx.home) {
        let expires = jwt_claims(&token).get("exp").and_then(as_float);
        let result = if expires.is_some_and(|e| e != 0.0 && e < now()) {
            Err(ProviderError::new("O login do Codex expirou. Abra o Codex para renovar."))
        } else {
            query(ctx.http, &token, &account, false)
        };
        match result {
            Ok(report) => return Ok(report),
            Err(e) if pasted.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    if !pasted.is_empty() {
        return from_web(ctx.http, &pasted);
    }
    Ok(Report::setup("codex", SETUP_HINT))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::testing::{Fake, ctx, home, jwt};

    fn wham() -> Value {
        json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": {"used_percent": 42, "limit_window_seconds": 18000, "reset_after_seconds": 3600},
                "secondary_window": {"used_percent": 12.5, "limit_window_seconds": 604800, "reset_at": 1893492000},
            },
        })
    }

    #[test]
    fn parse_windows() {
        let (windows, plan) = parse_usage(&wham(), 1000.0).unwrap();
        let got: Vec<_> = windows.iter().map(|w| (w.key.as_str(), w.label.as_str(), w.used)).collect();
        assert_eq!(got, [("session", "Sessão · 5h", Some(42.0)), ("weekly", "Semana", Some(12.5))]);
        assert_eq!(windows[0].resets_at, Some(4600.0));
        assert_eq!(windows[1].resets_at, Some(1893492000.0));
        assert_eq!(plan, "Plus");
        assert_eq!(window_name(Some(3600.0 * 3.0)).1, "Janela de 3h");
    }

    #[test]
    fn fetch_from_cli_login() {
        let home = home("codex-cli");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let token = jwt(&json!({"exp": now() + 3600.0}));
        std::fs::write(home.join(".codex/auth.json"), json!({"tokens": {"access_token": token, "account_id": "acc"}}).to_string()).unwrap();
        let seen = Mutex::new(Vec::new());
        let http = Fake::new(|req: &Request| {
            seen.lock().unwrap().push((req.header_value("Authorization").unwrap_or("").to_string(), req.header_value("ChatGPT-Account-Id").unwrap_or("").to_string()));
            Ok(wham())
        });
        let report = fetch(&ctx(&home, "auto", &[], &http)).unwrap();
        assert_eq!((report.state.as_str(), report.source.as_str()), ("ok", "Codex CLI"));
        assert_eq!(seen.lock().unwrap()[0], (format!("Bearer {token}"), "acc".to_string()));
        assert_eq!(fetch(&ctx(&home, "off", &[], &http)).unwrap().state, "off");
    }

    #[test]
    fn from_chatgpt_curl() {
        let home = home("codex-web");
        let calls = Mutex::new(Vec::new());
        let http = Fake::new(|req: &Request| {
            calls.lock().unwrap().push((req.url.clone(), req.header_value("Cookie").unwrap_or("").to_string(), req.header_value("Authorization").unwrap_or("").to_string(), req.header_value("ChatGPT-Account-Id").unwrap_or("").to_string()));
            if req.url == SESSION_URL { Ok(json!({"accessToken": "tok", "account": {"id": "acc2"}})) } else { Ok(wham()) }
        });
        let curl = "curl 'https://chatgpt.com/' -b '__Secure-next-auth.session-token=abc' -H 'user-agent: UA'";
        let report = fetch(&ctx(&home, "auto", &[("codex_session", curl)], &http)).unwrap();
        assert_eq!(report.source, "chatgpt.com");
        let calls = calls.lock().unwrap();
        assert_eq!(calls[0].1, "__Secure-next-auth.session-token=abc");
        assert_eq!((calls[1].2.as_str(), calls[1].3.as_str()), ("Bearer tok", "acc2"));
        assert_eq!(fetch(&ctx(&home, "auto", &[], &http)).unwrap().state, "setup");
    }
}
