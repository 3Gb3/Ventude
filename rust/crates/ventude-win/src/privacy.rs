//! Quem está usando o microfone e a câmera agora (o mesmo registro do ícone da bandeja do Windows).
//! Em `HKCU\...\CapabilityAccessManager\ConsentStore\{microphone,webcam}`, cada app tem
//! LastUsedTimeStart/LastUsedTimeStop; enquanto usa, LastUsedTimeStop fica 0. Apps "de desktop"
//! ficam em NonPackaged, com o caminho do .exe usando # no lugar de \.

use crate::registry::{self, HKCU};

const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrivacyState {
    pub mic: Vec<String>,
    pub cam: Vec<String>,
}

impl PrivacyState {
    /// "Microfone em uso por Discord, Zoom" ("" se ninguém).
    pub fn text(&self, cam: bool) -> String {
        let (apps, what) = if cam { (&self.cam, "Câmera") } else { (&self.mic, "Microfone") };
        if apps.is_empty() {
            return String::new();
        }
        let mut names = apps.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        if apps.len() > 3 {
            names += &format!(" e mais {}", apps.len() - 3);
        }
        format!("{what} em uso por {names}")
    }
}

/// "Microsoft.WindowsCamera_8wekyb3d8bbwe" -> "Windows Camera".
pub fn packaged_name(key: &str) -> String {
    let core = key.split('_').next().unwrap_or(key);
    let core = core.split_once('.').map(|(_, rest)| rest).unwrap_or(core);
    let chars: Vec<char> = core.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if c.is_uppercase() && i > 0 && !chars[i - 1].is_uppercase() {
            out.push(' ');
        }
        out.push(*c);
    }
    let out = out.trim().to_string();
    if out.is_empty() { key.to_string() } else { out }
}

pub fn in_use(start: Option<u64>, stop: Option<u64>) -> bool {
    stop.unwrap_or(1) == 0 && start.unwrap_or(0) > 0
}

fn apps_using(capability: &str) -> Vec<String> {
    let root = format!(r"{STORE}\{capability}");
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    let used = |key: &str| in_use(registry::qword(HKCU, key, "LastUsedTimeStart"), registry::qword(HKCU, key, "LastUsedTimeStop"));
    for child in registry::subkeys(HKCU, &root) {
        let key = format!(r"{root}\{child}");
        if child == "NonPackaged" {
            for exe in registry::subkeys(HKCU, &key) {
                if used(&format!(r"{key}\{exe}")) {
                    add(crate::process::app_name(&exe.replace('#', "\\")));
                }
            }
        } else if used(&key) {
            add(packaged_name(&child));
        }
    }
    names
}

/// Lê o estado agora (rápido: só registro).
pub fn read() -> PrivacyState {
    PrivacyState { mic: apps_using("microphone"), cam: apps_using("webcam") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_state() {
        assert_eq!(packaged_name("Microsoft.WindowsCamera_8wekyb3d8bbwe"), "Windows Camera");
        assert_eq!(packaged_name("Zoom"), "Zoom");
        assert!(in_use(Some(5), Some(0)));
        assert!(!in_use(Some(5), Some(9)));
        assert!(!in_use(None, Some(0)));
        let s = PrivacyState { mic: vec!["A".into(), "B".into(), "C".into(), "D".into()], cam: vec![] };
        assert_eq!(s.text(false), "Microfone em uso por A, B, C e mais 1");
        assert_eq!(s.text(true), "");
    }
}
