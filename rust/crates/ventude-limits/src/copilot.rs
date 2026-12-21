//! Limites do GitHub Copilot (requisições premium, chat e autocompletar do mês).
//!
//! Fontes, em ordem:
//! 1. Copilot instalado (VS Code, Visual Studio, JetBrains...): lê o token que a extensão guarda
//!    em `%LOCALAPPDATA%\github-copilot` (somente leitura).
//! 2. Token colado em Ajustes (`ghu_…` ou `gho_…`).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::{FetchContext, Fetched, ProviderError, Report, Window, as_float};
use crate::net::Request;
use crate::time::parse_instant;

pub const USER_URL: &str = "https://api.github.com/copilot_internal/user";
const SETUP_HINT: &str = "Entre no Copilot no seu editor (VS Code, por exemplo) ou cole o token em Ajustes.";
const QUOTAS: [(&str, &str, &str); 3] =
    [("premium_interactions", "premium", "Requisições premium · mês"), ("chat", "chat", "Chat · mês"), ("completions", "completions", "Autocompletar · mês")];
const PLANS: [(&str, &str); 5] = [("individual", "Pro"), ("individual_pro", "Pro+"), ("business", "Business"), ("enterprise", "Enterprise"), ("free", "Free")];
const MONTH: f64 = 30.0 * 86400.0;

pub fn token_paths(home: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        folders.push(PathBuf::from(local).join("github-copilot"));
    }
    folders.push(home.join("AppData").join("Local").join("github-copilot"));
    folders.push(home.join(".config").join("github-copilot"));
    let mut unique: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if !unique.contains(&folder) {
            unique.push(folder);
        }
    }
    unique.iter().flat_map(|f| [f.join("apps.json"), f.join("hosts.json")]).collect()
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// (token, usuário) guardado pela extensão do Copilot.
pub fn read_token(home: &Path) -> Option<(String, String)> {
    for path in token_paths(home) {
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&raw) else { continue };
        for (host, entry) in &data {
            let token = text(entry.get("oauth_token"));
            if host.starts_with("github.com") && !token.is_empty() {
                return Some((token, text(entry.get("user"))));
            }
        }
    }
    None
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

fn round1(value: f64) -> f64 {
    (value.clamp(0.0, 100.0) * 10.0).round() / 10.0
}

pub fn parse_user(data: &Value) -> Result<(Vec<Window>, String), ProviderError> {
    if !data.is_object() {
        return Err(ProviderError::new("Resposta inesperada do GitHub."));
    }
    let truthy = |key: &str| data.get(key).filter(|v| !v.is_null() && v.as_str() != Some(""));
    let reset = truthy("quota_reset_date").or_else(|| truthy("limited_user_reset_date")).and_then(parse_instant);
    let mut windows = Vec::new();
    if let Some(snapshots) = data.get("quota_snapshots").filter(|v| v.is_object()) {
        for (name, key, label) in QUOTAS {
            let Some(block) = snapshots.get(name).filter(|b| b.is_object()) else { continue };
            if block.get("unlimited").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let total = block.get("entitlement").and_then(as_float).filter(|t| *t != 0.0);
            let remaining = block.get("remaining").and_then(as_float);
            let mut left = block.get("percent_remaining").and_then(as_float);
            if left.is_none()
                && let (Some(total), Some(remaining)) = (total, remaining)
            {
                left = Some(remaining / total * 100.0);
            }
            let Some(left) = left else { continue };
            let detail = match (total, remaining) {
                (Some(t), Some(r)) => format!("{r:.0} de {t:.0} restantes"),
                _ => String::new(),
            };
            windows.push(Window { resets_at: reset, detail, period: Some(MONTH), ..Window::new(key, label, Some(round1(100.0 - left))) });
        }
    }
    let monthly = data.get("monthly_quotas").filter(|v| v.is_object());
    let left_quota = data.get("limited_user_quotas").filter(|v| v.is_object());
    if windows.is_empty()
        && let (Some(monthly), Some(left_quota)) = (monthly, left_quota)
    {
        // plano Free
        for name in ["chat", "completions"] {
            let total = monthly.get(name).and_then(as_float).filter(|t| *t != 0.0);
            let remaining = left_quota.get(name).and_then(as_float);
            let (Some(total), Some(remaining)) = (total, remaining) else { continue };
            let (_, key, label) = QUOTAS.iter().find(|(n, _, _)| *n == name).copied().unwrap_or_default();
            let detail = format!("{remaining:.0} de {total:.0} restantes");
            let used = round1((total - remaining) / total * 100.0);
            windows.push(Window { resets_at: reset, detail, period: Some(MONTH), ..Window::new(key, label, Some(used)) });
        }
    }
    let plan = data.get("copilot_plan").filter(|v| !v.is_null() && v.as_str() != Some("")).or_else(|| data.get("access_type_sku"));
    let plan = text(plan);
    let pretty = PLANS.iter().find(|(k, _)| *k == plan.to_lowercase()).map(|(_, v)| v.to_string()).unwrap_or_else(|| title(&plan.replace('_', " ")));
    Ok((windows, pretty))
}

pub fn fetch(ctx: &FetchContext) -> Fetched {
    if ctx.mode == "off" {
        return Ok(Report::new("copilot", "off"));
    }
    fetch_with(ctx, read_token(&ctx.home))
}

fn fetch_with(ctx: &FetchContext, found: Option<(String, String)>) -> Fetched {
    let pasted = (ctx.secret)("copilot_token").trim().to_string();
    if found.is_none() && pasted.is_empty() {
        return Ok(Report::setup("copilot", SETUP_HINT));
    }
    let (token, user) = found.unwrap_or_else(|| (pasted.strip_prefix("token ").unwrap_or(&pasted).trim().to_string(), String::new()));
    let req = Request::get(USER_URL)
        .header("Authorization", format!("token {token}"))
        .header("Accept", "application/json")
        .header("Editor-Version", "vscode/1.99.0")
        .header("Editor-Plugin-Version", "copilot-chat/0.26.0")
        .header("User-Agent", "GitHubCopilotChat/0.26.0")
        .header("X-Github-Api-Version", "2025-04-01")
        .timeout(12);
    let data = ctx.http.json(&req).map_err(|e| {
        log::info!("Copilot respondeu {}: {}", e.status, e.body.chars().take(200).collect::<String>());
        if matches!(e.status, 401 | 403 | 404) {
            ProviderError::permanent("O GitHub recusou o token do Copilot. Entre de novo no Copilot ou cole outro token.")
        } else {
            ProviderError::new(format!("Sem conexão com o GitHub ({e})."))
        }
    })?;
    let (windows, plan) = parse_user(&data)?;
    let message = if windows.is_empty() { "Sem limite no plano" } else { "" };
    Ok(Report { plan, account: user, source: "GitHub".into(), message: message.into(), ..Report::ok("copilot", windows) })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::net::NetError;
    use crate::testing::{Fake, ctx, home};

    fn paid() -> Value {
        json!({
            "copilot_plan": "individual",
            "quota_reset_date": "2030-02-01",
            "quota_snapshots": {
                "chat": {"unlimited": true},
                "completions": {"unlimited": true},
                "premium_interactions": {"entitlement": 300, "remaining": 75, "percent_remaining": 25.0, "unlimited": false},
            },
        })
    }

    #[test]
    fn parse_paid_and_free() {
        let (windows, plan) = parse_user(&paid()).unwrap();
        assert_eq!(plan, "Pro");
        assert_eq!(windows.iter().map(|w| (w.key.as_str(), w.used)).collect::<Vec<_>>(), [("premium", Some(75.0))]);
        assert_eq!(windows[0].detail, "75 de 300 restantes");
        assert!(windows[0].resets_at.is_some());
        let free = json!({
            "copilot_plan": "free",
            "monthly_quotas": {"chat": 50, "completions": 2000},
            "limited_user_quotas": {"chat": 40, "completions": 1000},
            "limited_user_reset_date": "2030-02-01",
        });
        let (windows, plan) = parse_user(&free).unwrap();
        assert_eq!(plan, "Free");
        assert_eq!(windows.iter().map(|w| (w.key.as_str(), w.used)).collect::<Vec<_>>(), [("chat", Some(20.0)), ("completions", Some(50.0))]);
        assert_eq!(title("copilot enterprise seat"), "Copilot Enterprise Seat");
    }

    #[test]
    fn fetch_with_pasted_token() {
        let home = home("copilot");
        let http = Fake::new(|req: &Request| {
            assert_eq!(req.header_value("Authorization"), Some("token ghu_x"));
            Ok(paid())
        });
        let report = fetch_with(&ctx(&home, "auto", &[("copilot_token", "token ghu_x")], &http), None).unwrap();
        assert_eq!((report.state.as_str(), report.windows[0].key.as_str()), ("ok", "premium"));
        let local = fetch_with(&ctx(&home, "auto", &[], &http), Some(("ghu_x".into(), "ana".into()))).unwrap();
        assert_eq!(local.account, "ana");
        assert_eq!(fetch_with(&ctx(&home, "auto", &[], &http), None).unwrap().state, "setup");
        let denied = Fake::new(|_: &Request| Err(NetError::http(401, "")));
        let err = fetch_with(&ctx(&home, "auto", &[("copilot_token", "ghu_x")], &denied), None).unwrap_err();
        assert!(err.message.contains("token") && !err.transient);
    }

    #[test]
    fn reads_local_token() {
        let home = home("copilot-local");
        let folder = home.join("AppData/Local/github-copilot");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("apps.json"), json!({"github.com:Iv1.abc": {"user": "ana", "oauth_token": "ghu_x"}}).to_string()).unwrap();
        assert!(token_paths(&home).contains(&folder.join("apps.json")));
    }
}
