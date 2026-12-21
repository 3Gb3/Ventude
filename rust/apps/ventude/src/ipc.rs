//! Canal local `\\.\pipe\ventude-<usuário>` (o mesmo nome e formato do QLocalServer da versão em
//! Python): `notify {json}` mostra um aviso na ilha; qualquer outra coisa abre a ilha. Serve para a
//! segunda execução trazer a primeira para a frente e para `ventude notify --title ...`.

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GENERIC_WRITE, GetLastError, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows::core::HSTRING;

pub const MAX_BYTES: usize = 4096;
const MAX_PER_SECOND: usize = 5;

pub fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
    format!(r"\\.\pipe\ventude-{user}")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Show,
    Toast { title: String, text: String, icon: String, seconds: f64 },
    Rejected(&'static str),
}

fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

/// Porta de `app.handle_ipc_payload`: até 5 avisos por segundo, textos cortados.
pub fn parse(payload: &[u8], recent: &mut Vec<Instant>, now: Instant) -> Message {
    if payload.len() > MAX_BYTES {
        return Message::Rejected("too_large");
    }
    let raw = payload.trim_ascii();
    let Some(rest) = raw.strip_prefix(b"notify") else { return Message::Show };
    let rest = rest.trim_ascii();
    if rest.is_empty() {
        return Message::Rejected("invalid");
    }
    recent.retain(|t| now.duration_since(*t).as_secs_f64() < 1.0);
    if recent.len() >= MAX_PER_SECOND {
        return Message::Rejected("rate_limited");
    }
    recent.push(now);
    let Ok(serde_json::Value::Object(data)) = serde_json::from_slice::<serde_json::Value>(rest) else {
        return Message::Rejected("invalid");
    };
    let field = |key: &str| match data.get(key) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let title = clip(&field("title"), 120);
    if title.is_empty() {
        return Message::Rejected("invalid");
    }
    let icon = clip(&field("icon"), 32);
    let seconds = match data.get("seconds") {
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(3.5),
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(3.5),
        _ => 3.5,
    };
    Message::Toast { title, text: clip(&field("text"), 240), icon: if icon.is_empty() { "bell".into() } else { icon }, seconds: seconds.clamp(1.0, 15.0) }
}

/// Escuta o canal numa thread; cada mensagem completa vai para `on_message`.
pub fn serve(on_message: impl Fn(Vec<u8>) + Send + 'static) {
    let spawned = std::thread::Builder::new().name("ventude-ipc".into()).spawn(move || {
        let name = HSTRING::from(pipe_name());
        loop {
            let pipe = unsafe {
                CreateNamedPipeW(
                    &name,
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    0,
                    MAX_BYTES as u32,
                    0,
                    None,
                )
            };
            if pipe.is_invalid() {
                log::warn!("canal local: não deu para criar {}", pipe_name());
                return;
            }
            let connected = unsafe { ConnectNamedPipe(pipe, None) }.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            if connected {
                let payload = read_all(pipe);
                on_message(payload);
            }
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("canal local: {e}");
    }
}

fn read_all(pipe: HANDLE) -> Vec<u8> {
    let mut payload = Vec::new();
    let mut buf = [0u8; 1024];
    while payload.len() <= MAX_BYTES + 64 {
        let mut read = 0u32;
        if unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) }.is_err() || read == 0 {
            break; // o cliente fechou (ERROR_BROKEN_PIPE)
        }
        payload.extend_from_slice(&buf[..read as usize]);
    }
    payload
}

/// Manda `payload` para o Ventude que já está aberto. `false` se ninguém escuta.
pub fn send(payload: &[u8]) -> bool {
    unsafe {
        let Ok(pipe) = CreateFileW(&HSTRING::from(pipe_name()), GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
        else {
            return false;
        };
        let mut written = 0u32;
        let ok = WriteFile(pipe, Some(payload), Some(&mut written), None).is_ok();
        let _ = CloseHandle(pipe);
        ok
    }
}

/// `ventude notify --title T --text M --icon I --seconds S` (ou `ventude notify "Título" "Texto"`).
pub fn notify_payload(args: &[String]) -> Option<Vec<u8>> {
    let (mut title, mut text, mut icon, mut seconds) = (String::new(), String::new(), "bell".to_string(), 3.5f64);
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1).cloned();
        match (args[i].as_str(), value) {
            ("--title" | "-t", Some(v)) => title = v,
            ("--text" | "-m", Some(v)) => text = v,
            ("--icon", Some(v)) => icon = v,
            ("--seconds", Some(v)) => seconds = v.parse().unwrap_or(seconds),
            (other, _) => {
                positional.push(other.to_string());
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    if title.is_empty() {
        title = positional.first().cloned().unwrap_or_default();
    }
    if text.is_empty() {
        text = positional.get(1).cloned().unwrap_or_default();
    }
    if title.trim().is_empty() {
        return None;
    }
    let body = serde_json::json!({ "title": title, "text": text, "icon": icon, "seconds": seconds });
    Some(format!("notify {body}").into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_and_toast() {
        let now = Instant::now();
        let mut recent = Vec::new();
        assert_eq!(parse(b"", &mut recent, now), Message::Show);
        assert_eq!(parse(b"show", &mut recent, now), Message::Show);
        let msg = parse(br#"notify {"title": " Build ", "text": "ok", "seconds": 99}"#, &mut recent, now);
        assert_eq!(msg, Message::Toast { title: "Build".into(), text: "ok".into(), icon: "bell".into(), seconds: 15.0 });
    }

    #[test]
    fn rejects_bad_input() {
        let now = Instant::now();
        let mut recent = Vec::new();
        assert_eq!(parse(&vec![b'a'; MAX_BYTES + 1], &mut recent, now), Message::Rejected("too_large"));
        assert_eq!(parse(b"notify", &mut recent, now), Message::Rejected("invalid"));
        assert_eq!(parse(b"notify [1]", &mut recent, now), Message::Rejected("invalid"));
        assert_eq!(parse(br#"notify {"text": "sem titulo"}"#, &mut recent, now), Message::Rejected("invalid"));
    }

    #[test]
    fn rate_limit() {
        let now = Instant::now();
        let mut recent = Vec::new();
        for _ in 0..MAX_PER_SECOND {
            assert!(matches!(parse(br#"notify {"title": "x"}"#, &mut recent, now), Message::Toast { .. }));
        }
        assert_eq!(parse(br#"notify {"title": "x"}"#, &mut recent, now), Message::Rejected("rate_limited"));
        let later = now + std::time::Duration::from_millis(1100);
        assert!(matches!(parse(br#"notify {"title": "x"}"#, &mut recent, later), Message::Toast { .. }));
    }

    #[test]
    fn cli_payload() {
        let args: Vec<String> = ["--title", "Oi", "--seconds", "2"].iter().map(|s| s.to_string()).collect();
        let payload = String::from_utf8(notify_payload(&args).unwrap()).unwrap();
        assert!(payload.starts_with("notify {"));
        assert!(payload.contains("\"title\":\"Oi\""));
        assert!(notify_payload(&[]).is_none());
        let positional: Vec<String> = ["Título", "Texto"].iter().map(|s| s.to_string()).collect();
        assert!(String::from_utf8(notify_payload(&positional).unwrap()).unwrap().contains("Texto"));
    }
}
