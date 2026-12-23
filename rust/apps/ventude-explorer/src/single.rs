//! Abrir o explorador de novo usa a janela que já está aberta (a usada por último), numa aba.
//! Cada janela escuta um canal com o número do seu processo.

use std::path::Path;

use crate::{Args, app};

/// Cabe qualquer caminho do Windows (32 mil caracteres).
const MAX_BYTES: usize = 128 * 1024;

fn pipe_name(pid: u32) -> String {
    format!(r"\\.\pipe\ventude-explorer-{pid}")
}

/// O pedido viaja com caminhos completos: a outra janela tem outra pasta atual.
fn encode(args: &Args) -> Vec<u8> {
    let full = |p: &Option<String>| {
        p.as_ref().map(|p| if Path::new(p).exists() { std::path::absolute(p).map_or_else(|_| p.clone(), |a| a.to_string_lossy().into_owned()) } else { p.clone() })
    };
    serde_json::json!({ "path": full(&args.path), "select": full(&args.select) }).to_string().into_bytes()
}

fn decode(payload: &[u8]) -> Option<Args> {
    if payload.len() > MAX_BYTES {
        return None;
    }
    let data: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let text = |key: &str| data.get(key).and_then(|v| v.as_str()).map(str::to_string);
    data.is_object().then(|| Args { path: text("path"), select: text("select"), new_window: false })
}

/// Entrega o pedido para uma janela aberta e a traz para a frente. `false`: não há nenhuma.
pub fn hand_over(args: &Args) -> bool {
    let payload = encode(args);
    for (hwnd, pid) in ventude_win::instance::sibling_windows() {
        if ventude_win::pipe::send(&pipe_name(pid), &payload) {
            ventude_win::taskbar::activate(hwnd);
            return true;
        }
    }
    false
}

pub fn serve() {
    ventude_win::pipe::serve(pipe_name(std::process::id()), MAX_BYTES, |payload| {
        if let Some(args) = decode(&payload) {
            app::post(move |app| app.open_request(args.path, args.select));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trip() {
        let args = Args { path: Some(r"C:\Não existe\ação".into()), select: None, new_window: false };
        assert_eq!(decode(&encode(&args)), Some(args));
        assert_eq!(decode(&encode(&Args::default())), Some(Args::default()));
        assert_eq!(decode(b"lixo"), None);
        assert_eq!(decode(b"[1]"), None);
        // caminho relativo que existe vira completo
        let here = Args { path: Some("src".into()), ..Default::default() };
        assert!(Path::new(&decode(&encode(&here)).unwrap().path.unwrap()).is_absolute());
    }
}
