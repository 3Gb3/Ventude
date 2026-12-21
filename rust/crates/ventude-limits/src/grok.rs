//! Limites do Grok.
//!
//! Fontes, em ordem:
//! 1. Grok CLI (xAI): lê o login de `~/.grok/auth.json` e consulta os créditos do ciclo.
//! 2. grok.com: com o cookie (ou o "Copiar como cURL") colado em Ajustes, lê o limite de créditos
//!    do plano (a tela "Utilização") com a conexão com cara de Chrome (o grok.com fica atrás do
//!    Cloudflare). Se não vier, cai nas consultas restantes por modo (`/rest/rate-limits`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::{FetchContext, Fetched, ProviderError, Report, Window, as_float, find_key, now};
use crate::net::{Http, NetError, Request};
use crate::time::parse_instant;
use crate::web::parse_pasted;

pub const CLI_BASE: &str = "https://cli-chat-proxy.grok.com/v1";
pub const WEB_LIMITS: &str = "https://grok.com/rest/rate-limits";
pub const WEB_CREDITS: &str = "https://grok.com/grok_api_v2.GrokBuildBilling/GetGrokCreditsConfig";
const WEB_MODELS: [(&str, &str); 5] = [("grok-4-auto", "Auto"), ("grok-4-fast", "Rápido"), ("grok-3", "Rápido"), ("grok-4", "Expert"), ("grok-4-heavy", "Heavy")];
const SETUP_HINT: &str = "Cole o cURL ou o cookie do grok.com em Ajustes (vale para o site, o app e os bots).";

pub fn auth_path(home: &Path) -> PathBuf {
    match std::env::var_os("GROK_HOME") {
        Some(base) if !base.is_empty() => PathBuf::from(base).join("auth.json"),
        _ => home.join(".grok").join("auth.json"),
    }
}

/// Login do Grok CLI: (token, expira_em, e-mail).
pub type CliLogin = (String, Option<f64>, String);

pub fn read_cli_token(home: &Path) -> Option<CliLogin> {
    if let Ok(env) = std::env::var("GROK_OAUTH_TOKEN")
        && !env.trim().is_empty()
    {
        return Some((env.trim().to_string(), None, String::new()));
    }
    read_cli_file(home)
}

fn read_cli_file(home: &Path) -> Option<CliLogin> {
    let data: Value = serde_json::from_str(&std::fs::read_to_string(auth_path(home)).ok()?).ok()?;
    let map = data.as_object()?;
    let mut entries: Vec<(u8, &Value)> = Vec::new();
    if map.get("key").is_some_and(Value::is_string) {
        entries.push((0, &data));
    }
    for (scope, entry) in map {
        if entry.get("key").is_some_and(Value::is_string) {
            let rank = if scope.starts_with("https://auth.x.ai") {
                0
            } else if scope.contains("accounts.x.ai") {
                1
            } else {
                2
            };
            entries.push((rank, entry));
        }
    }
    let (_, entry) = entries.into_iter().min_by_key(|(rank, _)| *rank)?;
    let key = entry.get("key")?.as_str()?.to_string();
    let expires = entry.get("expires_at").and_then(parse_instant);
    let email = entry.get("email").and_then(Value::as_str).unwrap_or("").to_string();
    Some((key, expires, email))
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

pub fn parse_billing(data: &Value) -> Option<Window> {
    let config = data.get("config").unwrap_or(data);
    let mut used = find_key(config, &["creditUsagePercent"]).and_then(as_float);
    if used.is_none() {
        let spent = find_key(config, &["onDemandUsed"]).and_then(as_float);
        let cap = find_key(config, &["onDemandCap"]).and_then(as_float).filter(|c| *c != 0.0);
        if let (Some(spent), Some(cap)) = (spent, cap) {
            used = Some(spent / cap * 100.0);
        }
    }
    let used = used?;
    let reset = config
        .get("currentPeriod")
        .and_then(|p| p.get("end"))
        .and_then(parse_instant)
        .or_else(|| find_key(config, &["billingPeriodEnd"]).and_then(parse_instant));
    Some(Window { resets_at: reset, ..Window::new("credits", "Créditos · ciclo atual", Some(round1(used))) })
}

fn from_cli(http: &dyn Http, (token, expires, email): &CliLogin) -> Fetched {
    if expires.is_some_and(|e| e < now()) {
        return Err(ProviderError::new("O login do Grok CLI expirou. Rode o comando grok para renovar."));
    }
    let request = |url: String, timeout: u64| {
        Request::get(url).header("Authorization", format!("Bearer {token}")).header("x-xai-token-auth", "xai-grok-cli").timeout(timeout)
    };
    let billing = http.json(&request(format!("{CLI_BASE}/billing?format=credits"), 15)).map_err(|e| {
        if matches!(e.status, 401 | 403) {
            ProviderError::new("Login do Grok CLI recusado. Rode grok e entre de novo.")
        } else {
            ProviderError::new(format!("Sem conexão com a xAI ({e})."))
        }
    })?;
    let window = parse_billing(&billing).ok_or_else(|| ProviderError::permanent("A xAI não informou créditos para esta conta."))?;
    let plan = http
        .json(&request(format!("{CLI_BASE}/settings"), 6))
        .ok()
        .and_then(|s| find_key(&s, &["subscription_tier_display"]).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    Ok(Report { plan, account: email.clone(), source: "Grok CLI".into(), ..Report::ok("grok", vec![window]) })
}

fn hours(seconds: f64) -> String {
    let h = seconds / 3600.0;
    if h >= 1.0 { format!("{h:.0}h") } else { format!("{:.0} min", seconds / 60.0) }
}

fn limit_block(data: &Value) -> &Value {
    let has = |v: &Value| v.get("remainingQueries").is_some() || v.get("remainingTokens").is_some();
    if has(data) {
        return data;
    }
    for name in ["highEffortRateLimits", "lowEffortRateLimits", "rateLimits", "limits"] {
        if let Some(block) = data.get(name).filter(|b| b.is_object() && has(b)) {
            return block;
        }
    }
    data
}

pub fn parse_rate(data: &Value, key: &str, label: &str, now: f64) -> Option<Window> {
    if !data.is_object() {
        return None;
    }
    let main = limit_block(data);
    let positive = |v: &Value| as_float(v).filter(|n| *n != 0.0);
    let mut unit = "consultas";
    let mut remaining = main.get("remainingQueries").and_then(as_float);
    let mut total = ["totalQueries", "maxQueries", "queryLimit", "limit", "total"].iter().find_map(|n| main.get(*n).and_then(positive));
    if remaining.is_none() || total.is_none() {
        remaining = main.get("remainingTokens").and_then(as_float);
        total = main.get("totalTokens").and_then(positive).or_else(|| main.get("maxTokens").and_then(positive));
        unit = "tokens";
    }
    let (remaining, total) = (remaining?, total?);
    let pick = |name: &str| main.get(name).and_then(positive).or_else(|| data.get(name).and_then(positive));
    let wait = pick("waitTimeSeconds");
    let window = pick("windowSizeSeconds");
    let used = ((total - remaining) / total * 100.0).clamp(0.0, 100.0);
    let mut detail = if unit == "consultas" {
        format!("{remaining:.0} de {total:.0} restantes")
    } else {
        format!("{:.0}% dos tokens restantes", remaining / total.max(1.0) * 100.0)
    };
    if let Some(w) = window {
        detail += &format!(" · janela de {}", hours(w));
    }
    Some(Window { resets_at: wait.map(|w| now + w), detail, period: window, ..Window::new(&format!("mode:{key}"), label, Some(round1(used))) })
}

// ---------- créditos do plano (a barra "Utilização" do grok.com) ----------
// O grok.com trocou as cotas por modelo por um limite de créditos, servido em gRPC-web
// (protobuf). Campos de GetGrokCreditsConfig:
//   1 (config) → 1: % usado (float) · 4/5: início/fim do ciclo (Timestamp)
//                7: por produto {1: produto, 2: % (float)} · 8: {1: tipo, 2: início, 3: fim}

#[derive(Debug, Clone, PartialEq)]
enum Proto {
    Varint(u64),
    Bytes(Vec<u8>),
}

fn varint(buf: &[u8], mut i: usize) -> Option<(u64, usize)> {
    let (mut value, mut shift) = (0u64, 0u32);
    loop {
        let b = *buf.get(i)?;
        i += 1;
        if shift < 64 {
            value |= u64::from(b & 0x7F) << shift;
        }
        if b & 0x80 == 0 {
            return Some((value, i));
        }
        shift += 7;
    }
}

/// Decodifica uma mensagem protobuf sem esquema: {campo: [valores brutos]}.
fn proto_fields(buf: &[u8]) -> Option<BTreeMap<u64, Vec<Proto>>> {
    let mut out: BTreeMap<u64, Vec<Proto>> = BTreeMap::new();
    let mut i = 0;
    while i < buf.len() {
        let (tag, next) = varint(buf, i)?;
        i = next;
        let value = match tag & 7 {
            0 => {
                let (v, next) = varint(buf, i)?;
                i = next;
                Proto::Varint(v)
            }
            1 | 5 => {
                let size = if tag & 7 == 1 { 8 } else { 4 };
                let bytes = buf.get(i..i + size)?.to_vec();
                i += size;
                Proto::Bytes(bytes)
            }
            2 => {
                let (size, next) = varint(buf, i)?;
                let end = next.checked_add(size as usize)?;
                let bytes = buf.get(next..end)?.to_vec();
                i = end;
                Proto::Bytes(bytes)
            }
            _ => return None,
        };
        out.entry(tag >> 3).or_default().push(value);
    }
    Some(out)
}

/// Primeiro quadro de dados de uma resposta gRPC-web (ignora o quadro de trailers).
fn grpc_web_message(raw: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while i + 5 <= raw.len() {
        let flag = raw[i];
        let size = u32::from_be_bytes([raw[i + 1], raw[i + 2], raw[i + 3], raw[i + 4]]) as usize;
        let frame = raw.get(i + 5..(i + 5 + size).min(raw.len()))?;
        if flag & 0x80 == 0 {
            return Some(frame);
        }
        i += 5 + size;
    }
    None
}

fn first<'a>(fields: &'a BTreeMap<u64, Vec<Proto>>, field: u64) -> Option<&'a Proto> {
    fields.get(&field).and_then(|v| v.first())
}

fn f32_of(value: Option<&Proto>) -> Option<f64> {
    match value {
        Some(Proto::Bytes(b)) if b.len() == 4 => Some(f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
        _ => None,
    }
}

fn timestamp(value: Option<&Proto>) -> Option<f64> {
    let Some(Proto::Bytes(b)) = value else { return None };
    match first(&proto_fields(b)?, 1) {
        Some(Proto::Varint(s)) if *s > 0 => Some(*s as f64),
        _ => None,
    }
}

pub fn parse_credits(raw: &[u8]) -> Option<Window> {
    let parsed = (|| {
        let message = grpc_web_message(raw).filter(|m| !m.is_empty())?;
        let top = proto_fields(message)?;
        let config = match first(&top, 1) {
            Some(Proto::Bytes(b)) => proto_fields(b)?,
            _ => BTreeMap::new(),
        };
        // proto3 omite o 0
        let used = f32_of(first(&config, 1)).or(if config.is_empty() { None } else { Some(0.0) })?;
        let start = timestamp(first(&config, 4));
        let end = timestamp(first(&config, 5));
        let mut parts = Vec::new();
        for item in config.get(&7).map(Vec::as_slice).unwrap_or_default() {
            let sub = match item {
                Proto::Bytes(b) => proto_fields(b)?,
                Proto::Varint(_) => BTreeMap::new(),
            };
            let product = match first(&sub, 1) {
                Some(Proto::Varint(p)) => Some(*p),
                _ => None,
            };
            let pct = f32_of(first(&sub, 2)).unwrap_or(0.0);
            let name = match product {
                Some(9) => "Grok Bot".to_string(),
                Some(p) => format!("Produto {p}"),
                None => "Produto None".to_string(),
            };
            parts.push(format!("{name} {pct:.0}%"));
        }
        Some((used, start, end, parts))
    })();
    let Some((used, start, end, parts)) = parsed else {
        if !raw.is_empty() {
            log::info!("GetGrokCreditsConfig em formato inesperado ({} bytes)", raw.len());
        }
        return None;
    };
    let period = match (start, end) {
        (Some(s), Some(e)) if e > s => Some(e - s),
        _ => None,
    };
    let days = period.map(|p| (p / 86400.0).round() as i64).unwrap_or(0);
    let kind = match days {
        1 => "diário",
        7 => "semanal",
        28..=31 => "mensal",
        _ => "",
    };
    let label = if kind.is_empty() { "Créditos · ciclo atual".to_string() } else { format!("Limite {kind}") };
    Some(Window { resets_at: end, detail: parts.join(" · "), period, ..Window::new("credits", &label, Some(round1(used.clamp(0.0, 100.0)))) })
}

fn web_error(e: &NetError) -> ProviderError {
    log::info!("grok.com respondeu {}: {}", e.status, e.body.chars().take(200).collect::<String>());
    if e.challenge() {
        return ProviderError::permanent(
            "O grok.com barrou a leitura (Cloudflare). Abra grok.com no navegador, tecle F12 > Rede, clique numa requisição para grok.com, use 'Copiar como cURL' e cole em Ajustes.",
        );
    }
    if matches!(e.status, 401 | 403) {
        return ProviderError::permanent("O grok.com recusou o cookie (expirou ou saiu da conta). Copie um novo em Ajustes.");
    }
    ProviderError::new(format!("Sem resposta do grok.com agora ({e})."))
}

fn from_web(http: &dyn Http, raw: &str) -> Fetched {
    let pasted = parse_pasted(raw);
    if pasted.cookie.is_empty() {
        return Err(ProviderError::permanent("Não achei o cookie no que foi colado em Ajustes."));
    }
    if pasted.cookie_value("sso").is_empty() && pasted.cookie_value("sso-rw").is_empty() {
        return Err(ProviderError::permanent("O cookie colado não tem o login do grok.com (sso). Copie de novo com a conta aberta."));
    }
    let mut headers: Vec<(String, String)> =
        pasted.headers.iter().filter(|(k, _)| !matches!(k.as_str(), "content-type" | "accept" | "cookie" | "user-agent")).map(|(k, v)| (k.clone(), v.clone())).collect();
    headers.push(("Cookie".into(), pasted.cookie.clone()));
    headers.push(("Origin".into(), "https://grok.com".into()));
    headers.push(("Referer".into(), "https://grok.com/".into()));
    if !pasted.user_agent.is_empty() {
        headers.push(("User-Agent".into(), pasted.user_agent.clone()));
    }
    let with_headers = |mut req: Request| {
        req.headers.extend(headers.iter().cloned());
        req.browser().timeout(12)
    };
    // Créditos do plano (gRPC-web com uma mensagem vazia).
    let mut credits_req = with_headers(Request { method: "POST", url: WEB_CREDITS.into(), body: Some(vec![0, 0, 0, 0, 0]), ..Default::default() });
    credits_req.headers.push(("Content-Type".into(), "application/grpc-web+proto".into()));
    credits_req.headers.push(("Accept".into(), "*/*".into()));
    credits_req.headers.push(("x-grpc-web".into(), "1".into()));
    match http.send(&credits_req) {
        Ok(raw) => {
            if let Some(credits) = parse_credits(&raw) {
                return Ok(Report { source: "grok.com".into(), ..Report::ok("grok", vec![credits]) });
            }
        }
        Err(e) => log::info!("Créditos do grok.com indisponíveis ({e}); usando cotas por modelo."),
    }
    let known: Vec<&str> = WEB_MODELS.iter().map(|(k, _)| *k).collect();
    let mut models: Vec<(String, String)> = pasted.models.iter().filter(|m| !known.contains(&m.as_str())).map(|m| (m.clone(), m.clone())).collect();
    models.extend(WEB_MODELS.iter().map(|(k, l)| (k.to_string(), l.to_string())));
    let mut windows: Vec<Window> = Vec::new();
    let mut errors: Vec<NetError> = Vec::new();
    for (model, label) in models {
        let req = with_headers(Request::post_json(WEB_LIMITS, &json!({"requestKind": "DEFAULT", "modelName": model})));
        match http.json(&req) {
            Ok(data) => {
                if let Some(window) = parse_rate(&data, &model, &label, now())
                    && !windows.iter().any(|w| w.label == window.label || (w.used == window.used && w.detail == window.detail))
                {
                    windows.push(window);
                }
            }
            Err(e) => {
                let stop = e.challenge() || matches!(e.status, 0 | 401 | 403);
                errors.push(e);
                if stop {
                    break; // o resto daria o mesmo erro
                }
            }
        }
    }
    if !windows.is_empty() {
        return Ok(Report { source: "grok.com".into(), ..Report::ok("grok", windows) });
    }
    if !errors.is_empty() {
        let worst = errors.iter().find(|e| e.challenge()).or_else(|| errors.iter().find(|e| matches!(e.status, 401 | 403))).unwrap_or(&errors[0]);
        return Err(web_error(worst));
    }
    Err(ProviderError::new("O grok.com respondeu, mas sem limites para esta conta."))
}

pub fn fetch(ctx: &FetchContext) -> Fetched {
    if ctx.mode == "off" {
        return Ok(Report::new("grok", "off"));
    }
    let cli = if matches!(ctx.mode.as_str(), "auto" | "cli") { read_cli_token(&ctx.home) } else { None };
    fetch_with(ctx, cli)
}

fn fetch_with(ctx: &FetchContext, cli: Option<CliLogin>) -> Fetched {
    let cookie = if matches!(ctx.mode.as_str(), "auto" | "web") { (ctx.secret)("grok_cookie") } else { String::new() };
    if let Some(cli) = cli {
        match from_cli(ctx.http, &cli) {
            Ok(report) => return Ok(report),
            Err(e) if cookie.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    if !cookie.is_empty() {
        return from_web(ctx.http, &cookie);
    }
    let hint = match ctx.mode.as_str() {
        "cli" => "Grok CLI não encontrado. Instale-o e faça login com o comando grok.",
        "web" => "Cole o cookie do grok.com em Ajustes.",
        _ => SETUP_HINT,
    };
    Ok(Report::setup("grok", hint))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::testing::{Fake, Raw, ctx, home};

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
    }

    /// Resposta real de GetGrokCreditsConfig (3% usado, ciclo semanal, Grok Bot 3%).
    fn credits() -> Vec<u8> {
        hex(concat!(
            "00000000520a500d00004040220c08fc8381d8061080dad6fd012a0c08fcf8a5d8061080dad6fd013a07",
            "08091500004040421e0802120c08fc8381d8061080dad6fd011a0c08fcf8a5d8061080dad6fd01580162",
            "006801800000000f677270632d7374617475733a300d0a"
        ))
    }

    #[test]
    fn cli_token_selection() {
        let home = home("grok-cli");
        std::fs::create_dir_all(home.join(".grok")).unwrap();
        let data = json!({
            "https://accounts.x.ai/sign-in": {"key": "old"},
            "https://auth.x.ai::client": {"key": "new", "expires_at": "2099-01-01T00:00:00Z", "email": "a@x"},
        });
        std::fs::write(home.join(".grok/auth.json"), data.to_string()).unwrap();
        let (token, expires, email) = read_cli_file(&home).unwrap();
        assert_eq!((token.as_str(), email.as_str()), ("new", "a@x"));
        assert!(expires.unwrap() > now());
    }

    #[test]
    fn parse_billing_and_rate() {
        let w = parse_billing(&json!({"config": {"creditUsagePercent": 42.5, "currentPeriod": {"end": "2030-01-01T00:00:00Z"}}})).unwrap();
        assert_eq!(w.used, Some(42.5));
        assert!(w.resets_at.is_some());
        let w2 = parse_billing(&json!({"config": {"onDemandUsed": {"val": "25"}, "onDemandCap": {"val": "100"}}})).unwrap();
        assert_eq!(w2.used, Some(25.0));
        assert!(parse_billing(&json!({"config": {}})).is_none());
        let rate = parse_rate(&json!({"windowSizeSeconds": 7200, "remainingQueries": 24, "totalQueries": 25}), "grok-3", "Rápido", 0.0).unwrap();
        assert_eq!(rate.used, Some(4.0));
        assert!(rate.detail.contains("24 de 25") && rate.detail.contains("2h") && rate.resets_at.is_none());
        let empty = parse_rate(&json!({"remainingQueries": 0, "totalQueries": 25, "waitTimeSeconds": 600}), "x", "X", 0.0).unwrap();
        assert_eq!((empty.used, empty.resets_at), (Some(100.0), Some(600.0)));
        let nested = parse_rate(&json!({"highEffortRateLimits": {"remainingQueries": 5, "totalQueries": 10}}), "x", "X", 0.0).unwrap();
        assert_eq!(nested.used, Some(50.0));
    }

    #[test]
    fn fetch_cli() {
        let home = home("grok-fetch-cli");
        let http = Fake::new(|req: &Request| {
            assert_eq!(req.header_value("Authorization"), Some("Bearer envtok"));
            if req.url.contains("/billing") { Ok(json!({"config": {"creditUsagePercent": 10}})) } else { Ok(json!({"subscription_tier_display": "SuperGrok"})) }
        });
        let report = fetch_with(&ctx(&home, "auto", &[], &http), Some(("envtok".into(), None, String::new()))).unwrap();
        assert_eq!((report.source.as_str(), report.plan.as_str(), report.windows[0].used), ("Grok CLI", "SuperGrok", Some(10.0)));
    }

    #[test]
    fn parse_credits_frames() {
        let w = parse_credits(&credits()).unwrap();
        assert_eq!((w.used, w.label.as_str(), w.detail.as_str()), (Some(3.0), "Limite semanal", "Grok Bot 3%"));
        assert_eq!((w.resets_at, w.period), (Some(1795783804.0), Some(7.0 * 86400.0)));
        assert!(parse_credits(b"").is_none());
        assert!(parse_credits(b"\x00\x00\x00\x00\x03\xff\xff\xff").is_none());
    }

    #[test]
    fn fetch_web_credits() {
        let home = home("grok-credits");
        let http = Raw::new(|req: &Request| {
            assert_eq!(req.url, WEB_CREDITS);
            assert_eq!(req.header_value("Cookie"), Some("sso=abc"));
            assert_eq!(req.header_value("Content-Type"), Some("application/grpc-web+proto"));
            Ok(credits())
        });
        let report = fetch_with(&ctx(&home, "web", &[("grok_cookie", "Cookie: sso=abc")], &http), None).unwrap();
        assert_eq!(report.windows.iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["credits"]);
        assert_eq!(report.windows[0].used, Some(3.0));
    }

    #[test]
    fn fetch_web_cookie_and_curl() {
        let home = home("grok-web");
        let http = Fake::new(|req: &Request| {
            if req.url == WEB_CREDITS {
                return Err(NetError::http(404, ""));
            }
            assert_eq!((req.method, req.header_value("Cookie")), ("POST", Some("sso=abc")));
            let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
            if body["modelName"] == "grok-4-heavy" {
                return Err(NetError::http(400, ""));
            }
            Ok(json!({"remainingQueries": 10, "totalQueries": 20, "windowSizeSeconds": 7200}))
        });
        let report = fetch_with(&ctx(&home, "auto", &[("grok_cookie", "Cookie: sso=abc")], &http), None).unwrap();
        assert_eq!(report.source, "grok.com");
        assert_eq!(report.windows.len(), 1); // resultados idênticos não se repetem

        let curl = "curl ^\"https://grok.com/rest/rate-limits^\" ^\n  -H ^\"accept: */*^\" ^\n  -H ^\"x-statsig-id: abc123^\" ^\n  -b ^\"sso=s1; sso-rw=s2; cf_clearance=cf^\" ^\n  -H ^\"user-agent: Mozilla/5.0 Edge^\" ^\n  --data-raw ^\"^{^\\^\"requestKind^\\^\":^\\^\"DEFAULT^\\^\",^\\^\"modelName^\\^\":^\\^\"grok-5^\\^\"^}^\"";
        let seen = Mutex::new(Vec::new());
        let http = Fake::new(|req: &Request| {
            if req.url == WEB_CREDITS {
                return Err(NetError::http(404, ""));
            }
            let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
            seen.lock().unwrap().push((body["modelName"].as_str().unwrap().to_string(), req.headers.clone()));
            Ok(json!({"remainingTokens": 50, "totalTokens": 200, "waitTimeSeconds": 60}))
        });
        let report = fetch_with(&ctx(&home, "web", &[("grok_cookie", curl)], &http), None).unwrap();
        let seen = seen.lock().unwrap();
        let (model, headers) = &seen[0];
        assert_eq!(model, "grok-5");
        let get = |name: &str| headers.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
        assert_eq!(get("Cookie"), Some("sso=s1; sso-rw=s2; cf_clearance=cf"));
        assert_eq!((get("User-Agent"), get("x-statsig-id")), (Some("Mozilla/5.0 Edge"), Some("abc123")));
        assert_eq!(report.windows[0].used, Some(75.0));
        assert!(report.windows[0].detail.contains("tokens"));

        let blocked = Fake::new(|_: &Request| Err(NetError::http(403, "cf-mitigated <html>")));
        let err = fetch_with(&ctx(&home, "web", &[("grok_cookie", "Cookie: sso=abc")], &blocked), None).unwrap_err();
        assert!(err.message.contains("Cloudflare") && !err.transient);
        assert_eq!(fetch_with(&ctx(&home, "auto", &[], &blocked), None).unwrap().state, "setup");
    }
}
