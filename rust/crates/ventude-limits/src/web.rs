//! O que o usuário cola do navegador: cookie puro, cabeçalhos, "Copiar como cURL" (bash e cmd) ou
//! PowerShell. Guardar o comando inteiro ajuda com o Cloudflare: o User-Agent e os cabeçalhos do
//! navegador vão junto na consulta. Também lê o conteúdo de um JWT (sem validar).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Cabeçalhos que não devem ser repetidos (o transporte calcula sozinho).
const SKIP: [&str; 6] = ["cookie", "content-length", "host", "accept-encoding", "connection", "priority"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pasted {
    pub cookie: String,
    pub user_agent: String,
    pub headers: BTreeMap<String, String>,
    pub models: Vec<String>,
}

impl Pasted {
    pub fn cookie_value(&self, name: &str) -> String {
        self.cookie
            .split(';')
            .filter_map(|part| part.trim().split_once('='))
            .find(|(key, _)| key.trim() == name)
            .map(|(_, value)| value.trim().to_string())
            .unwrap_or_default()
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("regex")
}

/// "Copiar como cURL (cmd)" escapa aspas e símbolos com ^.
fn unescape_cmd(text: &str) -> String {
    if !text.contains("^\"") && !text.contains("^%") {
        return text.to_string();
    }
    static CARET: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)\^(.)"));
    CARET.replace_all(text, "$1").into_owned()
}

/// Valores entre aspas depois de -H/-b etc. (aspas simples ou duplas).
fn quoted(text: &str, flags: &str) -> Vec<String> {
    let pattern = format!(r#"(?:{flags})\s+(?:\$)?('(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*")"#);
    re(&pattern)
        .captures_iter(text)
        .map(|c| {
            let raw = &c[1];
            raw[1..raw.len() - 1].replace("\\'", "'").replace("\\\"", "\"")
        })
        .collect()
}

fn models_in(body: &str) -> Vec<String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("modelName").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_string))
        .into_iter()
        .collect()
}

pub fn parse_pasted(text: &str) -> Pasted {
    let text = text.trim();
    let mut out = Pasted::default();
    if text.is_empty() {
        return out;
    }
    let text = unescape_cmd(text);
    let lowered = text.to_lowercase();

    // "curl ..." (Chrome, Edge, bash) ou "curl.exe ..." (Firefox > Copiar como cURL (Windows))
    static CURL: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|\n)curl(?:\.exe)?\s"));
    if CURL.is_match(&lowered) {
        for header in quoted(&text, "-H|--header") {
            let (name, value) = header.split_once(':').unwrap_or((&header, ""));
            let (name, value) = (name.trim().to_lowercase(), value.trim().to_string());
            if name.is_empty() {
                continue;
            }
            match name.as_str() {
                "cookie" => out.cookie = value,
                "user-agent" => out.user_agent = value,
                n if !SKIP.contains(&n) => {
                    out.headers.insert(name, value);
                }
                _ => {}
            }
        }
        for cookie in quoted(&text, "-b|--cookie") {
            out.cookie = cookie.trim().to_string();
        }
        for body in quoted(&text, "--data-raw|--data|--data-binary|-d") {
            out.models.extend(models_in(&body));
        }
        if let Some(agent) = quoted(&text, "-A|--user-agent").into_iter().next() {
            out.user_agent = agent;
        }
        return out;
    }

    if lowered.contains("new-object system.net.cookie") || lowered.contains("invoke-webrequest") {
        static COOKIE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)System\.Net\.Cookie\(\s*"([^"]+)"\s*,\s*"([^"]*)""#));
        static AGENT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)-UserAgent\s+"([^"]+)""#));
        static PAIR: LazyLock<Regex> = LazyLock::new(|| re(r#""([A-Za-z0-9-]+)"\s*=\s*"([^"]*)""#));
        static BODY: LazyLock<Regex> = LazyLock::new(|| re(r#"-Body\s+'([^']*)'|-Body\s+"((?:[^"\\]|\\.)*)""#));
        out.cookie = COOKIE.captures_iter(&text).map(|c| format!("{}={}", &c[1], &c[2])).collect::<Vec<_>>().join("; ");
        if let Some(c) = AGENT.captures(&text) {
            out.user_agent = c[1].to_string();
        }
        for c in PAIR.captures_iter(&text) {
            let name = c[1].to_lowercase();
            if !SKIP.contains(&name.as_str()) && name != "user-agent" {
                out.headers.insert(name, c[2].to_string());
            }
        }
        if let Some(c) = BODY.captures(&text) {
            let body = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or("");
            out.models.extend(models_in(body));
        }
        return out;
    }

    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() > 1 && lines.iter().take(2).all(|l| l.contains(':')) {
        // lista de cabeçalhos
        for line in &lines {
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            match name.trim().to_lowercase().as_str() {
                "cookie" => out.cookie = value.trim().to_string(),
                "user-agent" => out.user_agent = value.trim().to_string(),
                _ => {}
            }
        }
        return out;
    }

    let mut single = lines.join(" ");
    if single.to_lowercase().starts_with("cookie:") {
        single = single[7..].trim().to_string();
    }
    out.cookie = single.trim().trim_matches(['\'', '"']).to_string();
    out
}

/// Conteúdo (payload) de um JWT sem validar a assinatura: só para exp, sub, e-mail etc.
pub fn jwt_claims(token: &str) -> serde_json::Map<String, Value> {
    let Some(payload) = token.split('.').nth(1) else { return Default::default() };
    let Some(bytes) = base64_url(payload) else { return Default::default() };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(map)) => map,
        _ => Default::default(),
    }
}

/// Base64 "url-safe", com ou sem "=" no fim.
fn base64_url(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_formats() {
        let bash = r#"curl 'https://grok.com/x' -H 'cookie: a=1; b=2' -H 'User-Agent: UA' --data-raw '{"modelName":"m"}'"#;
        let p = parse_pasted(bash);
        assert_eq!((p.cookie.as_str(), p.user_agent.as_str(), p.models.clone()), ("a=1; b=2", "UA", vec!["m".to_string()]));
        assert_eq!(p.cookie_value("b"), "2");
        let ps = "$session.Cookies.Add((New-Object System.Net.Cookie(\"sso\", \"v1\", \"/\", \".grok.com\")))\n\
                  $session.Cookies.Add((New-Object System.Net.Cookie(\"sso-rw\", \"v2\", \"/\", \".grok.com\")))\n\
                  Invoke-WebRequest -UseBasicParsing -Uri \"https://grok.com/rest/rate-limits\" -UserAgent \"UA2\"";
        let p = parse_pasted(ps);
        assert_eq!((p.cookie.as_str(), p.user_agent.as_str()), ("sso=v1; sso-rw=v2", "UA2"));
        let headers = parse_pasted("Host: grok.com\nCookie: x=1\nUser-Agent: UA3");
        assert_eq!((headers.cookie.as_str(), headers.user_agent.as_str()), ("x=1", "UA3"));
        assert_eq!(parse_pasted("Cookie: z=9").cookie, "z=9");
        assert_eq!(parse_pasted("").cookie, "");
        // cURL (cmd) do Chrome: aspas escapadas com ^
        let cmd = r#"curl ^"https://claude.ai/api^" -H ^"cookie: sessionKey=sk-ant-1; lastActiveOrg=o1^""#;
        assert_eq!(parse_pasted(cmd).cookie_value("lastActiveOrg"), "o1");
    }

    #[test]
    fn jwt_payload() {
        // {"sub":"u1","exp":2000000000}
        let token = "e30.eyJzdWIiOiJ1MSIsImV4cCI6MjAwMDAwMDAwMH0.x";
        let claims = jwt_claims(token);
        assert_eq!(claims["sub"], "u1");
        assert_eq!(claims["exp"], 2000000000);
        assert!(jwt_claims("sem-pontos").is_empty());
    }
}
