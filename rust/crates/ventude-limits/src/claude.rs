//! Limites do Claude (sessão de 5h, semana e por modelo).
//!
//! Fontes, em ordem:
//! 1. Claude Code: lê o login de ~/.claude/.credentials.json (no Windows ou numa distribuição WSL
//!    aberta) e consulta o mesmo endpoint do /usage. Quando o token vence, renova como o próprio
//!    Claude Code faz e grava o token novo no mesmo arquivo, preservando todo o resto.
//! 2. claude.ai: com a sessionKey (ou o "Copiar como cURL") colada em Ajustes, consulta o uso da
//!    organização com uma conexão igual à do Chrome.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::model::{FetchContext, Fetched, ProviderError, Report, Window, as_float, now};
use crate::net::{Http, NetError, Request};
use crate::time::parse_instant;
use crate::web::parse_pasted;

pub const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// O atual primeiro; o antigo fica de reserva.
pub const TOKEN_URLS: [&str; 2] = ["https://platform.claude.com/v1/oauth/token", "https://console.anthropic.com/v1/oauth/token"];
pub const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
pub const OAUTH_BETA: &str = "oauth-2025-04-20";
pub const CODE_UA: &str = "claude-code/2.1.0";
pub const WEB_BASE: &str = "https://claude.ai/api/organizations";
/// Renova se faltar menos de 1 min.
const REFRESH_MARGIN: f64 = 60.0;

const WINDOWS: [(&str, &str, &str); 4] = [
    ("five_hour", "session", "Sessão · 5h"),
    ("seven_day", "weekly", "Semana · todos os modelos"),
    ("seven_day_opus", "weekly_opus", "Semana · Opus"),
    ("seven_day_sonnet", "weekly_sonnet", "Semana · Sonnet"),
];
const SETUP_HINT: &str = "Cole a sessionKey do claude.ai em Ajustes (vale para o Claude Desktop) ou use o Claude Code.";
const EXPIRED: &str = "O login do Claude Code expirou. Abra o Claude Code para renovar.";
const REFUSED: &str = "Token recusado. Abra o Claude Code e faça /login.";

#[derive(Debug, Clone)]
pub struct Credentials {
    pub path: PathBuf,
    pub oauth: Map<String, Value>,
}

impl Credentials {
    pub fn token(&self) -> &str {
        self.oauth.get("accessToken").and_then(Value::as_str).unwrap_or("")
    }

    pub fn expires_at(&self) -> Option<f64> {
        self.oauth.get("expiresAt").and_then(as_float).filter(|v| *v != 0.0).map(|v| v / 1000.0)
    }

    pub fn expired(&self, now: f64) -> bool {
        self.expires_at().is_some_and(|e| e < now + REFRESH_MARGIN)
    }

    fn text(&self, key: &str) -> &str {
        self.oauth.get(key).and_then(Value::as_str).unwrap_or("")
    }
}

// ---------------------------------------------------------------- onde está o login

/// Pastas de usuário das distribuições WSL já abertas (nunca liga o WSL). Guardado por 10 min.
fn wsl_homes() -> Vec<PathBuf> {
    static CACHE: Mutex<Option<(f64, Vec<PathBuf>)>> = Mutex::new(None);
    // Nos testes, nunca o WSL de verdade da máquina.
    if !cfg!(windows) || cfg!(test) {
        return Vec::new();
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((checked, homes)) = cache.as_ref()
        && now() - checked < 600.0 {
            return homes.clone();
        }
    let mut homes = Vec::new();
    let mut cmd = std::process::Command::new("wsl.exe");
    cmd.args(["--list", "--running", "--quiet"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    if let Ok(out) = cmd.output() {
        let raw = out.stdout;
        let text = if raw.contains(&0) {
            String::from_utf16_lossy(&raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
        } else {
            String::from_utf8_lossy(&raw).into_owned()
        };
        for distro in text.lines().map(|l| l.trim().trim_matches('\0')) {
            if distro.is_empty() || distro.contains(' ') {
                continue;
            }
            let root = PathBuf::from(format!(r"\\wsl.localhost\{distro}"));
            if let Ok(read) = std::fs::read_dir(root.join("home")) {
                homes.extend(read.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
            }
            homes.push(root.join("root"));
        }
    }
    *cache = Some((now(), homes.clone()));
    homes
}

pub fn credential_paths(home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(custom) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        paths.push(PathBuf::from(custom).join(".credentials.json"));
    }
    paths.push(home.join(".claude").join(".credentials.json"));
    paths
}

fn read(paths: &[PathBuf]) -> Option<Credentials> {
    paths.iter().find_map(|path| {
        let data: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let oauth = data.get("claudeAiOauth")?.as_object()?;
        oauth.get("accessToken").and_then(Value::as_str).filter(|t| !t.is_empty())?;
        Some(Credentials { path: path.clone(), oauth: oauth.clone() })
    })
}

/// Login do Claude Code no Windows; se não houver, no WSL (só distros já abertas).
pub fn find_credentials(home: &Path, wsl: bool) -> Option<Credentials> {
    read(&credential_paths(home)).or_else(|| {
        if !wsl {
            return None;
        }
        let paths: Vec<PathBuf> = wsl_homes().into_iter().map(|h| h.join(".claude").join(".credentials.json")).collect();
        read(&paths)
    })
}

// ---------------------------------------------------------------- renovação do login

/// Grava o token novo no arquivo do Claude Code sem mexer no resto.
fn write_back(path: &Path, old_token: &str, fields: &Map<String, Value>) -> std::io::Result<()> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "formato inesperado");
    let mut data: Value = serde_json::from_str(&std::fs::read_to_string(path)?).map_err(|_| invalid())?;
    let oauth = data.get_mut("claudeAiOauth").and_then(Value::as_object_mut).ok_or_else(invalid)?;
    match oauth.get("accessToken").and_then(Value::as_str) {
        Some(current) if current != old_token => return Ok(()), // o Claude Code renovou ao mesmo tempo
        _ => {}
    }
    for (k, v) in fields {
        oauth.insert(k.clone(), v.clone());
    }
    let text = serde_json::to_string_pretty(&data).map_err(|_| invalid())?;
    let tmp = path.with_file_name(format!("{}.ventude-tmp", path.file_name().unwrap_or_default().to_string_lossy()));
    std::fs::write(&tmp, &text)?;
    for attempt in 0..5u64 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            // O Claude Code está lendo o arquivo neste instante.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(100 * (attempt + 1)));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
    let result = std::fs::write(path, &text);
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Renova o token vencido como o Claude Code faz (refresh_token) e salva no arquivo.
pub fn refresh_login(http: &dyn Http, creds: &Credentials) -> Result<Credentials, ProviderError> {
    let refresh = creds.text("refreshToken").to_string();
    if refresh.is_empty() {
        return Err(ProviderError::new(EXPIRED));
    }
    let readonly = std::fs::metadata(&creds.path).map(|m| m.permissions().readonly()).unwrap_or(true);
    if readonly {
        return Err(ProviderError::new("O login do Claude Code expirou e o arquivo dele é somente leitura. Abra o Claude Code."));
    }
    let body = json!({"grant_type": "refresh_token", "refresh_token": refresh, "client_id": CLIENT_ID});
    let mut data = Value::Null;
    let mut last = String::new();
    for url in TOKEN_URLS {
        let req = Request::post_json(url, &body).header("User-Agent", CODE_UA);
        let attempt = http.json(&req).or_else(|e| if e.challenge() { http.json(&req.clone().browser()) } else { Err(e) });
        match attempt {
            Ok(value) => {
                data = value;
                break;
            }
            Err(e) => {
                if matches!(e.status, 400 | 401) && (e.body.is_empty() || e.body.contains("invalid_grant")) {
                    return Err(ProviderError::permanent("O login do Claude Code não vale mais. Abra o Claude Code e use /login."));
                }
                last = e.to_string();
            }
        }
    }
    let Some(access) = data.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()) else {
        let why = if last.is_empty() { "sem resposta".to_string() } else { last };
        return Err(ProviderError::new(format!("Não deu para renovar o login do Claude Code agora ({why}).")));
    };
    let expires_in = data.get("expires_in").and_then(as_float).filter(|v| *v != 0.0).unwrap_or(8.0 * 3600.0);
    let mut fields = Map::new();
    fields.insert("accessToken".into(), json!(access));
    let new_refresh = data.get("refresh_token").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or(&refresh);
    fields.insert("refreshToken".into(), json!(new_refresh));
    fields.insert("expiresAt".into(), json!(((now() + expires_in) * 1000.0) as i64));
    if let Some(scope) = data.get("scope").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        fields.insert("scopes".into(), json!(scope.split_whitespace().collect::<Vec<_>>()));
    }
    if write_back(&creds.path, creds.token(), &fields).is_err() {
        log::warn!("Token do Claude Code renovado, mas não foi possível gravar em {}", creds.path.display());
    }
    log::info!("Login do Claude Code renovado");
    let mut oauth = creds.oauth.clone();
    oauth.extend(fields);
    Ok(Credentials { path: creds.path.clone(), oauth })
}

// ---------------------------------------------------------------- leitura do uso

pub fn plan_label(subscription: &str, tier: &str) -> String {
    let text = format!("{subscription} {tier}").to_lowercase();
    if text.contains("max") {
        return if text.contains("20x") {
            "Max 20x"
        } else if text.contains("5x") {
            "Max 5x"
        } else {
            "Max"
        }
        .into();
    }
    for (key, label) in [("enterprise", "Enterprise"), ("team", "Team"), ("pro", "Pro")] {
        if text.contains(key) {
            return label.into();
        }
    }
    if text.contains("free") { "Free".into() } else { String::new() }
}

pub fn parse_usage(data: &Value) -> Result<Vec<Window>, ProviderError> {
    let Some(map) = data.as_object() else { return Err(ProviderError::new("Resposta inesperada do Claude.")) };
    let mut windows = Vec::new();
    for (field, key, label) in WINDOWS {
        let mut block = map.get(field).filter(|b| b.is_object());
        if field == "seven_day" && block.is_none() {
            block = map.get("seven_day_oauth_apps").filter(|b| b.is_object());
        }
        let Some(block) = block else { continue };
        let Some(used) = block.get("utilization").and_then(as_float) else { continue };
        let resets = block.get("resets_at").and_then(parse_instant);
        if key.starts_with("weekly_") && used <= 0.0 && resets.is_none() {
            continue; // janela por modelo sem uso nenhum: só polui a tela
        }
        let period = if key == "session" { 5.0 * 3600.0 } else { 7.0 * 86400.0 };
        windows.push(Window { resets_at: resets, period: Some(period), ..Window::new(key, label, Some(used)) });
    }
    if let Some(extra) = map.get("extra_usage").filter(|e| e.get("is_enabled").and_then(Value::as_bool) == Some(true))
        && let Some(used) = extra.get("utilization").and_then(as_float) {
            windows.push(Window::new("extra", "Uso extra · mês", Some(used)));
        }
    Ok(windows)
}

fn usage(http: &dyn Http, token: &str) -> Result<Value, NetError> {
    let req = Request::get(USAGE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", OAUTH_BETA)
        .header("User-Agent", CODE_UA)
        .timeout(12);
    http.json(&req)
}

fn from_code(http: &dyn Http, creds: Credentials, allow_refresh: bool) -> Fetched {
    let mut creds = creds;
    if creds.expired(now()) {
        if !allow_refresh {
            return Err(ProviderError::new(EXPIRED));
        }
        creds = refresh_login(http, &creds)?;
    }
    let data = match usage(http, creds.token()) {
        Ok(data) => data,
        Err(e) if e.status == 401 && allow_refresh && !creds.text("refreshToken").is_empty() => {
            creds = refresh_login(http, &creds)?;
            usage(http, creds.token()).map_err(|_| ProviderError::new(REFUSED))?
        }
        Err(e) if e.status == 401 => return Err(ProviderError::new(REFUSED)),
        Err(e) if e.status == 403 => {
            return Err(ProviderError::permanent(
                "Este login não permite ler o uso. Use /login no Claude Code (tokens do setup-token não servem).",
            ));
        }
        Err(e) if e.status == 429 => return Err(ProviderError::new("Consultas demais agora; tento de novo em instantes.")),
        Err(e) => return Err(ProviderError::new(format!("Sem conexão com a Anthropic ({e})."))),
    };
    let source = if creds.path.to_string_lossy().starts_with(r"\\wsl") { "Claude Code (WSL)" } else { "Claude Code" };
    Ok(Report {
        plan: plan_label(creds.text("subscriptionType"), creds.text("rateLimitTier")),
        source: source.into(),
        ..Report::ok("claude", parse_usage(&data)?)
    })
}

pub fn normalize_session_key(raw: &str) -> String {
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"sk-ant-[A-Za-z0-9_\-]+").expect("regex"));
    let raw = raw.trim();
    if let Some(found) = KEY.find(raw) {
        return found.as_str().to_string();
    }
    let value = parse_pasted(raw).cookie_value("sessionKey");
    if !value.is_empty() {
        return value.trim_matches('"').to_string();
    }
    let rest = raw.split_once("sessionKey=").map(|(_, r)| r).unwrap_or(raw);
    rest.split(';').next().unwrap_or("").trim().trim_matches('"').to_string()
}

fn web_error(e: &NetError, step: &str) -> ProviderError {
    log::info!("claude.ai ({step}) respondeu {}: {}", e, e.body.chars().take(200).collect::<String>());
    if e.challenge() {
        return ProviderError::permanent(
            "O claude.ai barrou a leitura (Cloudflare). Abra claude.ai no navegador, tecle F12 > Rede, clique numa \
             requisição para claude.ai, use 'Copiar como cURL' e cole em Ajustes.",
        );
    }
    match e.status {
        401 | 403 => ProviderError::permanent("A sessionKey do claude.ai expirou ou foi recusada. Copie uma nova em Ajustes."),
        429 => ProviderError::new("Consultas demais ao claude.ai agora; tento de novo em instantes."),
        _ => ProviderError::new(format!("Sem conexão com o claude.ai ({e}).")),
    }
}

fn from_web(http: &dyn Http, raw: &str) -> Fetched {
    let pasted = parse_pasted(raw);
    let session_key = normalize_session_key(raw);
    if session_key.is_empty() {
        return Err(ProviderError::permanent("Não achei a sessionKey no que foi colado em Ajustes."));
    }
    let cookie = if pasted.cookie.contains("sessionKey=") { pasted.cookie.clone() } else { format!("sessionKey={session_key}") };
    let request = |url: String| {
        let mut req = Request::get(url)
            .browser()
            .header("Cookie", cookie.clone())
            .header("Referer", "https://claude.ai/")
            .header("Origin", "https://claude.ai")
            .header("anthropic-client-platform", "web_claude_ai");
        if !pasted.user_agent.is_empty() {
            req = req.header("User-Agent", pasted.user_agent.clone());
        }
        req
    };
    let orgs = http.json(&request(WEB_BASE.into())).map_err(|e| web_error(&e, "organizações"))?;
    let orgs = orgs.as_array().filter(|o| !o.is_empty()).ok_or_else(|| ProviderError::permanent("Nenhuma organização encontrada nessa sessão."))?;
    let preferred = pasted.cookie_value("lastActiveOrg");
    let caps = |o: &Value| -> Vec<String> {
        o.get("capabilities").and_then(Value::as_array).map(|c| c.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect()).unwrap_or_default()
    };
    let org = orgs
        .iter()
        .find(|o| !preferred.is_empty() && o.get("uuid").and_then(Value::as_str) == Some(preferred.as_str()))
        .or_else(|| orgs.iter().find(|o| caps(o).iter().any(|c| c == "chat")))
        .unwrap_or(&orgs[0]);
    let uuid = org.get("uuid").and_then(Value::as_str).unwrap_or_default();
    let data = http.json(&request(format!("{WEB_BASE}/{uuid}/usage"))).map_err(|e| web_error(&e, "uso"))?;
    Ok(Report { plan: plan_label(&caps(org).join(" "), ""), source: "claude.ai".into(), ..Report::ok("claude", parse_usage(&data)?) })
}

pub fn fetch(ctx: &FetchContext) -> Fetched {
    let mode = ctx.mode.as_str();
    if mode == "off" {
        return Ok(Report::new("claude", "off"));
    }
    let creds = matches!(mode, "auto" | "code").then(|| find_credentials(&ctx.home, true)).flatten();
    let session = if matches!(mode, "auto" | "web") { (ctx.secret)("claude_session") } else { String::new() };
    let allow_refresh = ctx.option_bool("claude_refresh", true);
    if let Some(creds) = creds {
        match from_code(ctx.http, creds, allow_refresh) {
            Ok(report) => return Ok(report),
            Err(e) if session.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    if !session.is_empty() {
        return from_web(ctx.http, &session);
    }
    let hint = match mode {
        "code" => "Claude Code não encontrado. Instale-o e faça login com o comando claude.",
        "web" => "Cole a sessionKey do claude.ai em Ajustes.",
        _ => SETUP_HINT,
    };
    Ok(Report::setup("claude", hint))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Fake, ctx, home};

    fn usage_json() -> Value {
        json!({
            "five_hour": {"utilization": 6.0, "resets_at": "2025-11-04T04:59:59.943648+00:00"},
            "seven_day": {"utilization": 35.0, "resets_at": "2025-11-06T03:59:59.943679+00:00"},
            "seven_day_oauth_apps": null,
            "seven_day_opus": {"utilization": 0.0, "resets_at": null},
            "seven_day_sonnet": {"utilization": 12.0, "resets_at": "2025-11-06T03:59:59+00:00"},
            "extra_usage": {"is_enabled": true, "utilization": 24.5},
        })
    }

    fn write_claude(home: &Path, expires_ms: f64) -> PathBuf {
        let folder = home.join(".claude");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(".credentials.json");
        let data = json!({"claudeAiOauth": {
            "accessToken": "tok", "refreshToken": "ref", "expiresAt": expires_ms,
            "subscriptionType": "max", "rateLimitTier": "default_claude_max_5x"}});
        std::fs::write(&path, data.to_string()).unwrap();
        path
    }

    #[test]
    fn parses_usage_and_plans() {
        let windows = parse_usage(&usage_json()).unwrap();
        let keys: Vec<&str> = windows.iter().map(|w| w.key.as_str()).collect();
        assert_eq!(keys, ["session", "weekly", "weekly_sonnet", "extra"]);
        assert_eq!(windows[0].used, Some(6.0));
        assert!((windows[0].resets_at.unwrap() - 1762232399.943648).abs() < 1e-3);
        assert_eq!(plan_label("max", "default_claude_max_20x"), "Max 20x");
        assert_eq!(plan_label("max", "default_claude_max_5x"), "Max 5x");
        assert_eq!(plan_label("pro", ""), "Pro");
        assert_eq!(plan_label("", ""), "");
        assert!(parse_usage(&json!([])).is_err());
    }

    #[test]
    fn fetches_from_claude_code_without_touching_the_login() {
        let home = home("code");
        let path = write_claude(&home, (now() + 3600.0) * 1000.0);
        let fake = Fake::new(|req| {
            assert_eq!(req.header_value("Authorization"), Some("Bearer tok"));
            assert_eq!(req.header_value("anthropic-beta"), Some(OAUTH_BETA));
            assert!(!req.browser);
            Ok(usage_json())
        });
        let report = fetch(&ctx(&home, "auto", &[], &fake)).unwrap();
        assert_eq!((report.state.as_str(), report.plan.as_str(), report.source.as_str()), ("ok", "Max 5x", "Claude Code"));
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(raw["claudeAiOauth"]["refreshToken"], "ref");
    }

    #[test]
    fn expired_token_is_renewed_and_saved() {
        let home = home("renew");
        let path = write_claude(&home, (now() - 10.0) * 1000.0);
        let mut raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        raw["mcpOAuth"] = json!({"keep": true});
        std::fs::write(&path, raw.to_string()).unwrap();
        let fake = Fake::new(|req| {
            if req.method == "POST" {
                let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
                assert_eq!(body, json!({"grant_type": "refresh_token", "refresh_token": "ref", "client_id": CLIENT_ID}));
                return Ok(json!({"access_token": "tok2", "refresh_token": "ref2", "expires_in": 28800, "scope": "a b"}));
            }
            assert_eq!(req.header_value("Authorization"), Some("Bearer tok2"));
            Ok(usage_json())
        });
        assert_eq!(fetch(&ctx(&home, "auto", &[], &fake)).unwrap().state, "ok");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let oauth = &saved["claudeAiOauth"];
        assert_eq!((oauth["accessToken"].as_str(), oauth["refreshToken"].as_str()), (Some("tok2"), Some("ref2")));
        assert!(oauth["expiresAt"].as_f64().unwrap() > now() * 1000.0);
        assert_eq!(oauth["scopes"], json!(["a", "b"]));
        assert_eq!(oauth["subscriptionType"], "max");
        assert_eq!(saved["mcpOAuth"], json!({"keep": true}));
        assert!(!path.with_file_name(".credentials.json.ventude-tmp").exists());
    }

    #[test]
    fn expired_without_refresh_and_invalid_grant() {
        let home = home("expired");
        write_claude(&home, (now() - 10.0) * 1000.0);
        let never = Fake::new(|_| panic!("não deveria consultar"));
        let mut c = ctx(&home, "auto", &[], &never);
        c.options.insert("claude_refresh".into(), json!(false));
        assert!(fetch(&c).unwrap_err().message.contains("expirou"));
        let invalid = Fake::new(|_| Err(NetError::http(400, r#"{"error": "invalid_grant"}"#)));
        assert!(fetch(&ctx(&home, "auto", &[], &invalid)).unwrap_err().message.contains("/login"));
    }

    #[test]
    fn refresh_tries_next_endpoint() {
        let home = home("next");
        let path = write_claude(&home, (now() - 10.0) * 1000.0);
        let urls = Mutex::new(Vec::new());
        let fake = Fake::new(|req| {
            if req.method == "POST" {
                let mut urls = urls.lock().unwrap();
                urls.push(req.url.clone());
                if urls.len() == 1 {
                    return Err(NetError::http(404, "not found"));
                }
                return Ok(json!({"access_token": "tok3", "expires_in": 3600}));
            }
            Ok(usage_json())
        });
        assert_eq!(fetch(&ctx(&home, "auto", &[], &fake)).unwrap().state, "ok");
        assert_eq!(*urls.lock().unwrap(), TOKEN_URLS.to_vec());
        let oauth: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!((oauth["claudeAiOauth"]["accessToken"].as_str(), oauth["claudeAiOauth"]["refreshToken"].as_str()), (Some("tok3"), Some("ref")));
    }

    #[test]
    fn refused_token_message() {
        let home = home("401");
        write_claude(&home, (now() + 3600.0) * 1000.0);
        let fake = Fake::new(|_| Err(NetError::http(401, "")));
        let mut c = ctx(&home, "auto", &[], &fake);
        c.options.insert("claude_refresh".into(), json!(false));
        assert!(fetch(&c).unwrap_err().message.contains("login"));
    }

    #[test]
    fn web_fallback_uses_the_pasted_session() {
        let home = home("web");
        let calls = Mutex::new(Vec::new());
        let fake = Fake::new(|req| {
            assert!(req.browser);
            calls.lock().unwrap().push((req.url.clone(), req.header_value("Cookie").unwrap().to_string(), req.header_value("User-Agent").map(str::to_string)));
            if req.url.ends_with("/organizations") {
                return Ok(json!([{"uuid": "org1", "capabilities": ["chat"]}, {"uuid": "org2", "capabilities": ["chat", "claude_pro"]}]));
            }
            Ok(usage_json())
        });
        let report = fetch(&ctx(&home, "auto", &[("claude_session", "sessionKey=sk-ant-sid01-x; other=1")], &fake)).unwrap();
        assert_eq!((report.source.as_str(), report.plan.as_str()), ("claude.ai", ""));
        {
            let calls = calls.lock().unwrap();
            assert_eq!(calls[0].1, "sessionKey=sk-ant-sid01-x; other=1");
            assert_eq!(calls[0].2, None);
            assert!(calls[1].0.ends_with("/organizations/org1/usage"));
        }
        calls.lock().unwrap().clear();
        let curl = "curl 'https://claude.ai/api/organizations' -H 'user-agent: Mozilla/5.0 Test' -b 'lastActiveOrg=org2; sessionKey=sk-ant-sid01-abc_DEF-1'";
        let report = fetch(&ctx(&home, "web", &[("claude_session", curl)], &fake)).unwrap();
        assert_eq!(report.plan, "Pro");
        let calls = calls.lock().unwrap();
        assert_eq!(calls[0].2.as_deref(), Some("Mozilla/5.0 Test"));
        assert!(calls[0].1.contains("sessionKey=sk-ant-sid01-abc_DEF-1"));
        assert!(calls[1].0.ends_with("/organizations/org2/usage"));
        assert_eq!(normalize_session_key("  sk-ant-sid01-zz-yy  "), "sk-ant-sid01-zz-yy");
    }

    #[test]
    fn cloudflare_message_setup_and_off() {
        let home = home("cf");
        let blocked = Fake::new(|_| Err(NetError::http(403, "<title>Just a moment...</title>")));
        let err = fetch(&ctx(&home, "web", &[("claude_session", "sk-ant-sid01-x")], &blocked)).unwrap_err();
        assert!(err.message.contains("Cloudflare") && !err.transient);
        let never = Fake::new(|_| panic!("não deveria consultar"));
        // Sem Claude Code nem sessão: pede configuração (o WSL fica de fora num home vazio de teste).
        assert_eq!(fetch(&ctx(&home, "web", &[], &never)).unwrap().state, "setup");
        assert_eq!(fetch(&ctx(&home, "off", &[], &never)).unwrap().state, "off");
    }
}
