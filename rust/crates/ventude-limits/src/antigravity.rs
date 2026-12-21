//! Cotas do Gemini (e demais modelos) no Google Antigravity.
//!
//! O Antigravity roda um servidor de linguagem local. Enquanto o app está aberto, achamos o
//! processo, lemos o token CSRF da linha de comando e perguntamos as cotas por RPC em 127.0.0.1.
//! Nada sai da máquina. Com o app fechado, a ilha mostra o último valor conhecido e já considera
//! as renovações que passaram.

use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Value, json};

use crate::model::{FetchContext, Fetched, ProviderError, Report, Window, as_float, find_key};
use crate::net::{Http, Request};
use crate::time::parse_instant;

pub const RPC: &str = "/exa.language_server_pb.LanguageServerService/";
const METHODS: [&str; 3] = ["GetUserStatus", "RetrieveUserQuotaSummary", "GetCommandModelConfigs"];
const GROUPS: [&str; 5] = ["Gemini", "Claude", "GPT", "Outros", "Créditos"];
const NOT_RUNNING: &str = "Abra o Antigravity e faça login: as cotas aparecem enquanto ele está aberto.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProcess {
    pub pid: u32,
    pub csrf: String,
    pub command: String,
    pub ports: Vec<u16>,
    pub extension_port: Option<u16>,
    pub extension_csrf: String,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("regex válida")
}

pub fn parse_flag(command: &str, name: &str) -> Option<String> {
    let pattern = re(&format!(r#"--{}(?:=|\s+)("[^"]*"|'[^']*'|[^\s"']+)"#, regex::escape(name)));
    pattern.captures(command).map(|c| c[1].trim_matches(['"', '\'']).to_string())
}

pub fn parse_process(pid: u32, command: &str, ports: &[u16]) -> Option<ServerProcess> {
    static AGY: LazyLock<Regex> = LazyLock::new(|| re(r#"(^|[\\/\s"])agy(\.exe)?("|\s|$)"#));
    static SERVER: LazyLock<Regex> = LazyLock::new(|| re(r"language[_-]server"));
    let lowered = command.to_lowercase();
    let is_server = SERVER.is_match(&lowered) && lowered.contains("antigravity");
    if !(AGY.is_match(&lowered) || is_server) {
        return None; // ignora servidores de outros editores (ex.: Windsurf)
    }
    let csrf = parse_flag(command, "csrf_token")?;
    let mut ports: Vec<u16> = ports.iter().copied().filter(|p| *p > 0).collect();
    ports.sort_unstable();
    ports.dedup();
    Some(ServerProcess {
        pid,
        csrf,
        command: command.to_string(),
        ports,
        extension_port: parse_flag(command, "extension_server_port").and_then(|p| p.parse().ok()),
        extension_csrf: parse_flag(command, "extension_server_csrf_token").unwrap_or_default(),
    })
}

/// Servidores do Antigravity abertos agora.
#[cfg(windows)]
pub fn find_processes() -> Vec<ServerProcess> {
    use ventude_win::process;
    process::list()
        .into_iter()
        .filter(|p| {
            let name = p.name.to_lowercase();
            name.starts_with("language_server") || name.starts_with("agy")
        })
        .filter_map(|p| {
            let command = process::command_line(p.pid)?;
            parse_process(p.pid, &command, &process::listening_ports(p.pid))
        })
        .collect()
}

#[cfg(not(windows))]
pub fn find_processes() -> Vec<ServerProcess> {
    Vec::new()
}

/// Codinomes internos (ex.: argon, MODEL_PLACEHOLDER_M7) em vez do nome do modelo.
pub fn is_internal(label: &str) -> bool {
    static INTERNAL: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9]+([_.-][A-Za-z0-9]+)*$"));
    let text = label.trim();
    if !INTERNAL.is_match(text) {
        return false;
    }
    let is_lower = text.chars().any(char::is_alphabetic) && !text.chars().any(char::is_uppercase);
    let upper = text.to_uppercase();
    is_lower || upper.starts_with("MODEL_") || upper.starts_with("PLACEHOLDER")
}

pub fn family(label: &str) -> &'static str {
    let lowered = label.to_lowercase();
    if is_internal(label) {
        "Outros"
    } else if lowered.contains("gemini") {
        "Gemini"
    } else if ["claude", "sonnet", "opus", "haiku"].iter().any(|n| lowered.contains(n)) {
        "Claude"
    } else if lowered.contains("gpt") || lowered.contains("oss") {
        "GPT"
    } else {
        "Outros"
    }
}

pub fn pretty_label(label: &str) -> String {
    if !is_internal(label) {
        return label.to_string();
    }
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(model_)?(placeholder_)?"));
    static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| re(r"[_.-]+"));
    let text = PREFIX.replace(label.trim(), "");
    let text = SEPARATORS.replace_all(&text, " ").trim().to_string();
    let text = if text.is_empty() { label.to_string() } else { text };
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn base(label: &str) -> String {
    label.split(" (").next().unwrap_or(label).trim().to_string()
}

fn variant(label: &str) -> String {
    static VARIANT: LazyLock<Regex> = LazyLock::new(|| re(r"\(([^)]*)\)\s*$"));
    VARIANT.captures(label).map(|c| c[1].trim().to_string()).unwrap_or_else(|| label.to_string())
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

#[derive(Default)]
struct Entries {
    order: Vec<(String, f64, Option<f64>)>,
    internal: Vec<String>,
}

impl Entries {
    fn add(&mut self, label: &str, quota: &Value, node: &Value) {
        let truthy = |v: Option<&Value>| v.filter(|v| !v.is_null() && v.as_str() != Some("") && v.as_f64() != Some(0.0)).cloned();
        let reset = truthy(quota.get("resetTime")).or_else(|| truthy(node.get("resetTime"))).as_ref().and_then(parse_instant);
        let fraction = match quota.get("remainingFraction").and_then(as_float) {
            Some(f) => f,
            None if reset.is_none() => return,
            None => 0.0, // proto3 omite zero: sem fração + com renovação = esgotado
        };
        let used = round1((1.0 - fraction).clamp(0.0, 1.0) * 100.0);
        let label = if label.is_empty() { "Modelo" } else { label };
        let name = pretty_label(label);
        if is_internal(label) && !self.internal.contains(&name) {
            self.internal.push(name.clone());
        }
        if !self.order.iter().any(|(n, _, _)| *n == name) {
            self.order.push((name, used, reset));
        }
    }

    fn visit(&mut self, node: &Value, inherited: &str) {
        match node {
            Value::Object(map) => {
                let label = ["label", "displayName", "modelName", "bucketId"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
                    .unwrap_or("")
                    .to_string();
                let current = if label.is_empty() { inherited.to_string() } else { label };
                if let Some(quota) = map.get("quotaInfo").filter(|q| q.as_object().is_some_and(|o| !o.is_empty())) {
                    self.add(&current, quota, node);
                }
                if let Some(remaining) = map.get("remaining").filter(|r| r.is_object()) {
                    self.add(&current, remaining, node);
                }
                for (key, value) in map {
                    if key != "quotaInfo" && key != "remaining" {
                        self.visit(value, &current);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|v| self.visit(v, inherited)),
            _ => {}
        }
    }
}

/// Extrai a cota de cada modelo de qualquer formato conhecido (GetUserStatus ou resumo novo).
///
/// Cada modelo vira uma linha, agrupada pela família. Só variantes do mesmo modelo com a mesma
/// cota, como "Gemini 3 Pro (High)" e "(Low)", viram uma linha só.
pub fn extract(data: &Value) -> (Vec<Window>, String, String) {
    let mut entries = Entries::default();
    entries.visit(data, "");
    let mut merged: Vec<((String, f64, i64), Vec<String>)> = Vec::new();
    for (label, used, reset) in &entries.order {
        let key = (base(label), *used, reset.map(|r| (r / 60.0).floor() as i64).unwrap_or(0));
        match merged.iter_mut().find(|(k, _)| *k == key) {
            Some((_, labels)) => labels.push(label.clone()),
            None => merged.push((key, vec![label.clone()])),
        }
    }
    static SLUG: LazyLock<Regex> = LazyLock::new(|| re(r"[^a-z0-9]+"));
    let mut windows: Vec<Window> = merged
        .into_iter()
        .map(|((base, used, reset_min), labels)| {
            let name = if labels.len() == 1 { labels[0].clone() } else { base };
            let detail = if labels.len() == 1 { String::new() } else { format!("Variantes: {}", labels.iter().map(|l| variant(l)).collect::<Vec<_>>().join(", ")) };
            let group = if entries.internal.contains(&labels[0]) { "Outros" } else { family(&name) };
            let key = format!("model:{}", SLUG.replace_all(&name.to_lowercase(), "-").trim_matches('-'));
            Window {
                resets_at: (reset_min != 0).then_some(reset_min as f64 * 60.0),
                detail,
                group: group.into(),
                ..Window::new(&key, &name, Some(used))
            }
        })
        .collect();
    windows.sort_by_key(|w| (GROUPS.iter().position(|g| *g == w.group).unwrap_or(9), w.label.to_lowercase()));

    let monthly = find_key(data, &["monthlyPromptCredits"]).and_then(as_float);
    let available = find_key(data, &["availablePromptCredits"]).and_then(as_float);
    if let (Some(monthly), Some(available)) = (monthly, available)
        && monthly > 0.0
        && available >= 0.0
    {
        let used = round1(((1.0 - available / monthly) * 100.0).clamp(0.0, 100.0));
        windows.push(Window {
            detail: format!("{available:.0} de {monthly:.0}"),
            group: "Créditos".into(),
            ..Window::new("credits", "Créditos de prompt", Some(used))
        });
    }
    let plan = match find_key(data, &["planName", "tierName", "subscriptionTier"]) {
        Some(Value::Object(map)) => map.get("name").or_else(|| map.get("displayName")).and_then(Value::as_str).unwrap_or("").to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let account = find_key(data, &["email"]).and_then(Value::as_str).unwrap_or("").to_string();
    (windows, plan, account)
}

type Endpoint = (&'static str, u16, String);

fn candidates(proc: &ServerProcess) -> Vec<Endpoint> {
    let mut out: Vec<Endpoint> = Vec::new();
    for port in &proc.ports {
        for scheme in ["https", "http"] {
            out.push((scheme, *port, proc.csrf.clone()));
        }
    }
    if let Some(ext) = proc.extension_port {
        let csrf = if proc.extension_csrf.is_empty() { proc.csrf.clone() } else { proc.extension_csrf.clone() };
        out.push(("http", ext, csrf));
        out.push(("https", ext.saturating_add(1), proc.csrf.clone()));
    }
    let mut unique = Vec::new();
    for item in out {
        if !unique.contains(&item) {
            unique.push(item);
        }
    }
    unique
}

fn query(http: &dyn Http, (scheme, port, csrf): &Endpoint) -> Result<Option<Report>, ProviderError> {
    let body = json!({"metadata": {"ideName": "antigravity", "extensionName": "antigravity", "ideVersion": "unknown", "locale": "pt-BR"}});
    let (mut plan, mut account) = (String::new(), String::new());
    for (i, method) in METHODS.iter().enumerate() {
        let req = Request::post_json(format!("{scheme}://127.0.0.1:{port}{RPC}{method}"), &body)
            .header("X-Codeium-Csrf-Token", csrf.clone())
            .header("Connect-Protocol-Version", "1")
            .timeout(4)
            .local();
        let data = match http.json(&req) {
            Ok(data) => data,
            Err(e) if i == 0 && e.status == 0 => return Ok(None), // porta ou protocolo errado
            Err(_) => continue,
        };
        let (windows, found_plan, found_account) = extract(&data);
        if plan.is_empty() {
            plan = found_plan;
        }
        if account.is_empty() {
            account = found_account;
        }
        if !windows.is_empty() {
            return Ok(Some(Report { plan, account, source: "Antigravity".into(), ..Report::ok("antigravity", windows) }));
        }
    }
    if !plan.is_empty() || !account.is_empty() {
        return Err(ProviderError::new("O Antigravity respondeu, mas sem cotas. Use um modelo uma vez e atualize."));
    }
    Ok(None)
}

/// Último endereço que respondeu (evita procurar o processo a cada consulta).
static ENDPOINT: Mutex<Option<Endpoint>> = Mutex::new(None);

pub fn fetch(ctx: &FetchContext) -> Fetched {
    fetch_with(ctx, &ENDPOINT, &find_processes)
}

fn fetch_with(ctx: &FetchContext, cache: &Mutex<Option<Endpoint>>, find: &dyn Fn() -> Vec<ServerProcess>) -> Fetched {
    if ctx.mode == "off" {
        return Ok(Report::new("antigravity", "off"));
    }
    let known = cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(endpoint) = known {
        if let Some(report) = query(ctx.http, &endpoint)? {
            return Ok(report);
        }
        *cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    let processes = find();
    for proc in &processes {
        for endpoint in candidates(proc) {
            if let Some(report) = query(ctx.http, &endpoint)? {
                *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(endpoint);
                return Ok(report);
            }
        }
    }
    if ctx.previous.as_ref().is_some_and(|p| !p.windows.is_empty()) {
        return Err(ProviderError::new("Antigravity fechado. Mostrando o último valor conhecido."));
    }
    if !processes.is_empty() {
        return Err(ProviderError::new("Antigravity aberto, mas não respondeu. Tento de novo em breve."));
    }
    Ok(Report::setup("antigravity", NOT_RUNNING))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::NetError;
    use crate::testing::{Fake, ctx, home};

    const WIN_CMD: &str = r#""C:\Users\Ana\AppData\Local\Programs\Antigravity\resources\app\extensions\antigravity\bin\language_server_windows_x64.exe" --enable_lsp --csrf_token 3f2a-77 --extension_server_port 53110 --app_data_dir antigravity"#;

    fn status() -> Value {
        json!({
            "userStatus": {
                "email": "ana@example.com",
                "planStatus": {"planInfo": {"planName": "Pro", "monthlyPromptCredits": 50000}, "availablePromptCredits": 40000},
                "cascadeModelConfigData": {"clientModelConfigs": [
                    {"label": "Gemini 3 Pro (High)", "quotaInfo": {"remainingFraction": 0.75, "resetTime": "2030-01-01T10:00:00Z"}},
                    {"label": "Gemini 3 Pro (Low)", "quotaInfo": {"remainingFraction": 0.75, "resetTime": "2030-01-01T10:00:00Z"}},
                    {"label": "Claude Sonnet 4.5", "quotaInfo": {"resetTime": "2030-01-01T08:00:00Z"}},
                    {"label": "GPT-OSS 120B", "quotaInfo": {}},
                ]},
            }
        })
    }

    #[test]
    fn parse_windows_process_and_flags() {
        let proc = parse_process(1234, WIN_CMD, &[53112, 53111]).unwrap();
        assert_eq!((proc.csrf.as_str(), proc.extension_port), ("3f2a-77", Some(53110)));
        assert_eq!(proc.ports, [53111, 53112]);
        let windsurf = WIN_CMD.replace("Antigravity", "Windsurf").replace("antigravity", "windsurf");
        assert!(parse_process(1, &windsurf, &[]).is_none());
        assert!(parse_process(1, &WIN_CMD.replace("--csrf_token 3f2a-77", ""), &[]).is_none());
        assert_eq!(parse_flag(r#"x --csrf_token="a b""#, "csrf_token").as_deref(), Some("a b"));
    }

    #[test]
    fn extract_groups_models_and_zero_fraction() {
        let (windows, plan, account) = extract(&status());
        let get = |label: &str| windows.iter().find(|w| w.label == label);
        assert_eq!((plan.as_str(), account.as_str()), ("Pro", "ana@example.com"));
        assert_eq!(get("Gemini 3 Pro").unwrap().used, Some(25.0));
        assert!(get("Gemini 3 Pro").unwrap().detail.contains("High"));
        assert_eq!(get("Claude Sonnet 4.5").unwrap().used, Some(100.0)); // sem fração + com renovação = esgotado
        assert!(get("GPT-OSS 120B").is_none());
        assert_eq!(get("Créditos de prompt").unwrap().used, Some(20.0));
        assert!(windows[0].label.starts_with("Gemini"));
    }

    #[test]
    fn keeps_each_model_and_groups_codenames() {
        let quota = |f: f64| json!({"remainingFraction": f, "resetTime": "2030-01-01T10:00:00Z"});
        let data = json!({"clientModelConfigs": [
            {"label": "Gemini 3 Pro (High)", "quotaInfo": quota(0.9)},
            {"label": "Gemini 3 Flash", "quotaInfo": quota(0.9)},
            {"label": "Claude Opus 4.5 (Thinking)", "quotaInfo": quota(0.9)},
            {"label": "GPT-OSS 120B (Medium)", "quotaInfo": quota(0.5)},
            {"modelName": "argon", "quotaInfo": quota(0.1)},
            {"modelName": "MODEL_PLACEHOLDER_M9", "quotaInfo": {"remainingFraction": 1}},
        ]});
        let (windows, _, _) = extract(&data);
        let get = |label: &str| windows.iter().find(|w| w.label == label).unwrap();
        for label in ["Gemini 3 Pro (High)", "Gemini 3 Flash", "Claude Opus 4.5 (Thinking)"] {
            get(label);
        }
        assert_eq!((get("Argon").group.as_str(), get("Gemini 3 Flash").group.as_str()), ("Outros", "Gemini"));
        assert_eq!(get("M9").group, "Outros");
        assert_eq!(get("GPT-OSS 120B (Medium)").group, "GPT");
        assert_eq!(windows.iter().map(|w| w.group.as_str()).collect::<Vec<_>>(), ["Gemini", "Gemini", "Claude", "GPT", "Outros", "Outros"]);
        let report = Report::ok("antigravity", windows);
        assert_eq!(report.headline(0.0, "").unwrap().group, "Gemini"); // o argon (90%) não vai para o anel
        assert_eq!(report.headline(0.0, "model:argon").unwrap().label, "Argon");
        assert_eq!(report.headline(0.0, "model:sumiu").unwrap().group, "Gemini");
    }

    #[test]
    fn extract_summary_format() {
        let data = json!({"groups": [{"displayName": "Gemini", "buckets": [{"displayName": "Gemini Pro", "remaining": {"remainingFraction": 0.4}, "resetTime": 1893492000}]}]});
        let (windows, _, _) = extract(&data);
        assert_eq!((windows[0].label.as_str(), windows[0].used), ("Gemini Pro", Some(60.0)));
        assert_eq!(windows[0].resets_at, Some(1893492000.0));
    }

    #[test]
    fn fetch_uses_discovered_port_and_closed() {
        let home = home("antigravity");
        let proc = parse_process(1234, WIN_CMD, &[53111]).unwrap();
        let calls = Mutex::new(Vec::new());
        let http = Fake::new(|req: &Request| {
            calls.lock().unwrap().push((req.url.clone(), req.header_value("X-Codeium-Csrf-Token").unwrap_or("").to_string(), req.local));
            if req.url.starts_with("https://127.0.0.1:53111") { Ok(status()) } else { Err(NetError::new("refused")) }
        });
        let cache = Mutex::new(None);
        let found = || vec![proc.clone()];
        let report = fetch_with(&ctx(&home, "auto", &[], &http), &cache, &found).unwrap();
        assert_eq!((report.state.as_str(), report.source.as_str()), ("ok", "Antigravity"));
        assert_eq!(calls.lock().unwrap()[0], (format!("https://127.0.0.1:53111{RPC}GetUserStatus"), "3f2a-77".to_string(), true));
        calls.lock().unwrap().clear();
        fetch_with(&ctx(&home, "auto", &[], &http), &cache, &found).unwrap(); // reaproveita a porta encontrada
        assert_eq!(calls.lock().unwrap().len(), 1);

        let none = || Vec::new();
        let empty = Mutex::new(None);
        assert_eq!(fetch_with(&ctx(&home, "auto", &[], &http), &empty, &none).unwrap().state, "setup");
        let mut with_previous = ctx(&home, "auto", &[], &http);
        with_previous.previous = Some(Report::ok("antigravity", vec![Window::new("m", "Gemini", Some(10.0))]));
        assert!(fetch_with(&with_previous, &empty, &none).unwrap_err().message.contains("fechado"));
    }
}
