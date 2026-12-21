//! HTTP dos provedores. Duas "caras": a do Ventude (APIs comuns: Anthropic, GitHub...) e a do
//! Chrome (sites atrás do Cloudflare: claude.ai, chatgpt.com, grok.com, cursor.com), em que o
//! `wreq` reproduz o TLS e o HTTP/2 do navegador — o que no Python era o `curl_cffi`.
//!
//! Os provedores falam com [`Http`], não com o `wreq`: nos testes entra um falso.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;
use wreq::header::{HeaderName, HeaderValue};

pub const USER_AGENT: &str = "Ventude/1.0 (+desktop)";

const CHALLENGE_MARKERS: [&str; 6] =
    ["just a moment", "cf-chl", "challenge-platform", "cf_chl_opt", "attention required! | cloudflare", "cf-mitigated"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetError {
    pub message: String,
    pub status: u16,
    pub body: String,
}

impl NetError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), status: 0, body: String::new() }
    }

    pub fn http(status: u16, body: impl Into<String>) -> Self {
        Self { message: format!("HTTP {status}"), status, body: body.into() }
    }

    /// O Cloudflare barrou a requisição (desafio "Just a moment...").
    pub fn challenge(&self) -> bool {
        if !matches!(self.status, 403 | 429 | 503) {
            return false;
        }
        let body = self.body.to_lowercase();
        CHALLENGE_MARKERS.iter().any(|m| body.contains(m))
    }
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NetError {}

/// `quote(text, safe='')` do Python: tudo fora de letras, números e `_.-~` vira `%XX`.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Endereço com parâmetros de consulta (`?a=1&b=x%20y`).
pub fn url(base: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return base.to_string();
    }
    let query: Vec<String> = params.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect();
    format!("{base}{}{}", if base.contains('?') { '&' } else { '?' }, query.join("&"))
}

/// Uma requisição: método, endereço, cabeçalhos e corpo.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    /// Com a cara do Chrome (sites atrás do Cloudflare).
    pub browser: bool,
    /// Servidor local com certificado próprio (Antigravity): aceita o certificado, e só em 127.0.0.1.
    pub local: bool,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self { method: "GET", url: url.into(), timeout: Duration::from_secs(15), ..Default::default() }
    }

    pub fn post_json(url: impl Into<String>, body: &Value) -> Self {
        let mut req = Self { method: "POST", url: url.into(), timeout: Duration::from_secs(15), ..Default::default() };
        req.body = Some(serde_json::to_vec(body).unwrap_or_default());
        req.headers.push(("Content-Type".into(), "application/json".into()));
        req
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    pub fn timeout(mut self, seconds: u64) -> Self {
        self.timeout = Duration::from_secs(seconds);
        self
    }

    pub fn browser(mut self) -> Self {
        self.browser = true;
        self
    }

    pub fn local(mut self) -> Self {
        self.local = true;
        self
    }

    /// Endereço em 127.0.0.1 (o único onde o certificado próprio é aceito).
    pub fn is_loopback(&self) -> bool {
        ["https://127.0.0.1:", "http://127.0.0.1:"].iter().any(|p| self.url.starts_with(p))
    }

    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Quem faz as requisições (o de verdade é [`Net`]).
pub trait Http: Send + Sync {
    fn send(&self, req: &Request) -> Result<Vec<u8>, NetError>;

    fn json(&self, req: &Request) -> Result<Value, NetError> {
        let raw = self.send(req)?;
        if raw.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&raw).map_err(|_| NetError::new("resposta inválida"))
    }
}

/// HTTP de verdade, com `wreq`, num tokio de uma thread só (criado na primeira requisição).
pub struct Net;

struct Clients {
    runtime: tokio::runtime::Runtime,
    plain: wreq::Client,
    browser: wreq::Client,
    local: wreq::Client,
}

fn clients() -> Result<&'static Clients, NetError> {
    static CLIENTS: OnceLock<Result<Clients, String>> = OnceLock::new();
    CLIENTS
        .get_or_init(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            let redirects = || wreq::redirect::Policy::limited(10);
            let plain = wreq::Client::builder().redirect(redirects()).build().map_err(|e| e.to_string())?;
            let browser = wreq::Client::builder()
                .emulation(wreq_util::Emulation::Chrome137)
                .redirect(redirects())
                .build()
                .map_err(|e| e.to_string())?;
            // Só para 127.0.0.1 (o servidor do Antigravity usa certificado próprio).
            let local = wreq::Client::builder().tls_cert_verification(false).tls_verify_hostname(false).no_proxy().build().map_err(|e| e.to_string())?;
            Ok(Clients { runtime, plain, browser, local })
        })
        .as_ref()
        .map_err(|e| NetError::new(format!("sem HTTP: {e}")))
}

/// Uma requisição por vez: o runtime é de uma thread e as consultas são de minuto em minuto.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Http for Net {
    fn send(&self, req: &Request) -> Result<Vec<u8>, NetError> {
        let clients = clients()?;
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if req.local && !req.is_loopback() {
            return Err(NetError::new("certificado próprio só vale para 127.0.0.1"));
        }
        let client = if req.local {
            &clients.local
        } else if req.browser {
            &clients.browser
        } else {
            &clients.plain
        };
        let method = wreq::Method::from_bytes(req.method.as_bytes()).map_err(|_| NetError::new("método inválido"))?;
        let mut builder = client.request(method, &req.url).timeout(req.timeout);
        if req.browser {
            if req.header_value("accept").is_none() {
                builder = builder.header("Accept", "application/json, text/plain, */*");
            }
        } else {
            if req.header_value("user-agent").is_none() {
                builder = builder.header("User-Agent", USER_AGENT);
            }
            if req.header_value("accept").is_none() {
                builder = builder.header("Accept", "application/json, text/xml, */*");
            }
        }
        for (name, value) in &req.headers {
            let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) else {
                continue;
            };
            builder = builder.header(name, value);
        }
        if let Some(body) = &req.body {
            builder = builder.body(body.clone());
        }
        clients.runtime.block_on(async move {
            let resp = builder.send().await.map_err(describe)?;
            let status = resp.status().as_u16();
            let mitigated = resp.headers().contains_key("cf-mitigated");
            let bytes = resp.bytes().await.map_err(describe)?;
            if status >= 400 {
                let mut body: String = String::from_utf8_lossy(&bytes).chars().take(600).collect();
                if mitigated {
                    body = format!("cf-mitigated {body}");
                }
                return Err(NetError::http(status, body));
            }
            Ok(bytes.to_vec())
        })
    }
}

fn describe(err: wreq::Error) -> NetError {
    if err.is_timeout() {
        return NetError::new("tempo esgotado");
    }
    let text = err.to_string();
    NetError::new(text.lines().next().unwrap_or("falha de conexão").chars().take(160).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_detection() {
        assert!(NetError::http(403, "<title>Just a moment...</title>").challenge());
        assert!(!NetError::http(403, r#"{"error":"forbidden"}"#).challenge());
        assert!(!NetError::http(500, "just a moment").challenge());
    }
}
