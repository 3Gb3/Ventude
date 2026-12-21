//! Apps em segundo plano: os ícones da bandeja que estão abertos agora (registro `NotifyIconSettings`
//! do Windows 11), com fechar (pede para a janela fechar) e encerrar (termina o processo).

use std::collections::{HashMap, HashSet};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};
use windows::core::BOOL;

use crate::{process, registry};

const ROOT: &str = r"Control Panel\NotifyIconSettings";
/// Ícones do próprio Windows ou de quem roda o Ventude pelo Python: não aparecem.
const HIDDEN: &[&str] = &["explorer.exe", "securityhealthsystray.exe", "monotificationux.exe", "python.exe", "pythonw.exe"];

#[derive(Debug, Clone, PartialEq)]
pub struct TrayApp {
    pub name: String,
    pub exe: String,
    /// PNG que o Windows guarda do ícone (pode vir vazio).
    pub icon: Vec<u8>,
}

/// '{GUID}\pasta\app.exe' (como o Windows guarda) -> caminho de verdade.
pub fn resolve_known_folder(path: &str) -> String {
    let env = |name: &str, fallback: &str| std::env::var(name).unwrap_or_else(|_| fallback.to_string());
    let windir = env("SystemRoot", r"C:\Windows");
    let Some(rest) = path.strip_prefix('{') else { return path.to_string() };
    let Some((guid, tail)) = rest.split_once("}\\") else { return path.to_string() };
    let base = match guid.to_ascii_uppercase().as_str() {
        "6D809377-6AF0-444B-8957-A3773F02200E" => std::env::var("ProgramW6432").unwrap_or_else(|_| env("ProgramFiles", r"C:\Program Files")),
        "7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E" => env("ProgramFiles(x86)", r"C:\Program Files (x86)"),
        "F38BF404-1D43-42F2-9305-67DE0B28FC23" => windir,
        "1AC14E77-02E7-4E5D-B744-2EB1AE5198B7" => format!(r"{windir}\System32"),
        "D65231B0-B2F1-4857-A4CE-A8E7C6EA7D27" => format!(r"{windir}\SysWOW64"),
        _ => return path.to_string(),
    };
    format!(r"{base}\{tail}")
}

/// Caminho (minúsculo) -> PIDs de tudo que está aberto agora.
pub fn running() -> HashMap<String, Vec<u32>> {
    let mut out: HashMap<String, Vec<u32>> = HashMap::new();
    let own = std::process::id();
    for p in process::list() {
        if p.pid == 0 || p.pid == 4 || p.pid == own {
            continue;
        }
        let path = process::image_path(p.pid);
        if !path.is_empty() {
            out.entry(path.to_lowercase()).or_default().push(p.pid);
        }
    }
    out
}

/// O próprio Ventude (instalado, rodando pelo Python ou esta versão).
pub fn is_ventude(app: &TrayApp) -> bool {
    let exe = app.exe.to_lowercase();
    let own = std::env::current_exe().map(|p| p.display().to_string().to_lowercase()).unwrap_or_default();
    exe == own || exe.rsplit('\\').next().is_some_and(|n| n.starts_with("ventude")) || app.name.trim().eq_ignore_ascii_case("ventude")
}

/// Apps com ícone na bandeja que estão abertos agora, por nome.
pub fn tray_apps() -> Vec<TrayApp> {
    let running = running();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for sub in registry::subkeys(registry::HKCU, ROOT) {
        let key = format!(r"{ROOT}\{sub}");
        let exe = resolve_known_folder(&registry::string(registry::HKCU, &key, "ExecutablePath").unwrap_or_default());
        let lowered = exe.to_lowercase();
        let file = lowered.rsplit('\\').next().unwrap_or_default().to_string();
        if exe.is_empty() || HIDDEN.contains(&file.as_str()) || !running.contains_key(&lowered) || !seen.insert(lowered) {
            continue;
        }
        let tip = registry::string(registry::HKCU, &key, "InitialTooltip").unwrap_or_default();
        let tip = tip.trim_matches(|c: char| c.is_whitespace() || c == '\u{202a}' || c == '\u{202c}');
        let name = tip.lines().next().filter(|l| !l.trim().is_empty()).map(str::to_string).unwrap_or_else(|| process::app_name(&exe));
        let icon = registry::binary(registry::HKCU, &key, "IconSnapshot").unwrap_or_default();
        out.push(TrayApp { name: name.chars().take(48).collect(), exe, icon });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// PIDs abertos de um .exe (menos o próprio Ventude).
pub fn pids_for(exe: &str) -> Vec<u32> {
    running().remove(&exe.to_lowercase()).unwrap_or_default()
}

/// Pede para as janelas (mesmo escondidas) dos processos fecharem. Quantas receberam o pedido.
pub fn post_close(pids: &[u32]) -> usize {
    struct Ctx<'a> {
        pids: &'a [u32],
        sent: usize,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut Ctx) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if ctx.pids.contains(&pid) && unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok() {
            ctx.sent += 1;
        }
        true.into()
    }
    if pids.is_empty() {
        return 0;
    }
    let mut ctx = Ctx { pids, sent: 0 };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.sent
}

/// Termina os processos na hora. (terminados, negados)
pub fn terminate(pids: &[u32]) -> (usize, usize) {
    let (mut done, mut denied) = (0, 0);
    for pid in pids {
        unsafe {
            match OpenProcess(PROCESS_TERMINATE, false, *pid) {
                Ok(handle) => {
                    if TerminateProcess(handle, 0).is_ok() {
                        done += 1;
                    } else {
                        denied += 1;
                    }
                    let _ = CloseHandle(handle);
                }
                Err(_) => denied += 1,
            }
        }
    }
    (done, denied)
}

/// Fecha (ou encerra, com `force`) um app em segundo plano. Devolve a frase para mostrar.
pub fn close_app(name: &str, exe: &str, force: bool) -> String {
    let pids = pids_for(exe);
    if pids.is_empty() {
        return format!("{name} já fechou");
    }
    if !force {
        return if post_close(&pids) > 0 {
            format!("Pedindo para {name} fechar…")
        } else {
            format!("{name} não tem janela para fechar: use Encerrar")
        };
    }
    match terminate(&pids) {
        (0, _) => format!("O Windows não deixou encerrar {name} (rode como administrador)"),
        (_, 0) => format!("{name} encerrado"),
        (_, denied) => format!("{name} encerrado em parte ({denied} processo(s) recusaram)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_folders() {
        let program_files = std::env::var("ProgramW6432").or_else(|_| std::env::var("ProgramFiles")).unwrap_or_else(|_| r"C:\Program Files".into());
        assert_eq!(resolve_known_folder(r"{6D809377-6AF0-444B-8957-A3773F02200E}\App\app.exe"), format!(r"{program_files}\App\app.exe"));
        assert_eq!(resolve_known_folder(r"C:\x\y.exe"), r"C:\x\y.exe");
        assert_eq!(resolve_known_folder(r"{00000000-0000-0000-0000-000000000000}\a.exe"), r"{00000000-0000-0000-0000-000000000000}\a.exe");
        assert!(is_ventude(&TrayApp { name: "Ventude".into(), exe: r"C:\x\other.exe".into(), icon: Vec::new() }));
    }
}
