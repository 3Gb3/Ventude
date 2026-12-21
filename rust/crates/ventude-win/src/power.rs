//! Central de Energia: bloquear, suspender, hibernar, reiniciar, desligar (com ou sem instalar
//! atualizações), sair da sessão; manter acordado (cafeína) e o selo de atualização pendente.

use std::os::windows::process::CommandExt;

use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
use windows::Win32::Security::{AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetSuspendState, SetThreadExecutionState};
use windows::Win32::System::Shutdown::{EWX_LOGOFF, ExitWindowsEx, InitiateShutdownW, LockWorkStation, SHUTDOWN_FLAGS, SHUTDOWN_REASON};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, w};

use crate::registry;

const PENDING_KEYS: [&str; 2] = [
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
];
const SHUTDOWN_RESTART: u32 = 0x04;
const SHUTDOWN_POWEROFF: u32 = 0x08;
const SHUTDOWN_INSTALL_UPDATES: u32 = 0x40;
const SHTDN_REASON: u32 = 0x0002_0000 | 0x0000_0003 | 0x8000_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerAction {
    pub key: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub destructive: bool,
    pub words: &'static [&'static str],
    pub needs_update: bool,
}

const fn action(key: &'static str, title: &'static str, icon: &'static str, destructive: bool, words: &'static [&'static str], needs_update: bool) -> PowerAction {
    PowerAction { key, title, icon, destructive, words, needs_update }
}

pub const ACTIONS: [PowerAction; 8] = [
    action("lock", "Bloquear o PC", "lock", false, &["bloquear", "lock", "travar"], false),
    action("sleep", "Suspender", "moon", false, &["suspender", "dormir", "sleep", "suspensão"], false),
    action("hibernate", "Hibernar", "hibernation", false, &["hibernar", "hibernate", "hibernação"], false),
    action("restart", "Reiniciar", "rotate-cw", true, &["reiniciar", "restart", "reboot"], false),
    action("shutdown", "Desligar", "power", true, &["desligar", "shutdown", "power off"], false),
    action("update_restart", "Atualizar e reiniciar", "refresh-badge", true, &["atualizar e reiniciar", "update"], true),
    action("update_shutdown", "Atualizar e desligar", "power-badge", true, &["atualizar e desligar", "update"], true),
    action("logoff", "Sair da sessão", "log-out", true, &["sair da sessão", "logoff", "trocar usuário"], false),
];

pub fn by_key(key: &str) -> Option<&'static PowerAction> {
    ACTIONS.iter().find(|a| a.key == key)
}

/// O Windows Update está esperando reiniciar para terminar de instalar?
pub fn update_pending() -> bool {
    PENDING_KEYS.iter().any(|k| registry::key_exists(registry::HKLM, k))
}

/// Ações disponíveis agora (as de atualização só quando há uma pendente).
pub fn available(pending: bool) -> Vec<&'static PowerAction> {
    ACTIONS.iter().filter(|a| pending || !a.needs_update).collect()
}

/// Ações que combinam com o que foi digitado na busca.
pub fn matching(text: &str) -> Vec<&'static PowerAction> {
    let lowered = text.trim().to_lowercase();
    if lowered.chars().count() < 3 {
        return Vec::new();
    }
    if matches!(lowered.as_str(), "energia" | "power" | "desligar pc") {
        return ACTIONS.iter().collect();
    }
    ACTIONS
        .iter()
        .filter(|a| {
            let title = a.title.to_lowercase();
            std::iter::once(title.as_str()).chain(a.words.iter().copied()).any(|n| n.starts_with(&lowered) || n.contains(&lowered))
        })
        .collect()
}

fn spawn(program: &str, args: &[&str]) {
    let _ = std::process::Command::new(program).args(args).creation_flags(CREATE_NO_WINDOW).spawn();
}

fn enable_shutdown_privilege() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut luid = LUID::default();
        let ok = LookupPrivilegeValueW(PCWSTR::null(), w!("SeShutdownPrivilege"), &mut luid).is_ok() && {
            let privileges = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None).is_ok()
        };
        let _ = CloseHandle(token);
        ok
    }
}

fn install_updates_then(flags: u32) -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let uso = std::path::Path::new(&root).join("System32").join("UsoClient.exe");
    if uso.exists() {
        let _ = std::process::Command::new(uso).arg("StartInstall").creation_flags(CREATE_NO_WINDOW).status();
    }
    enable_shutdown_privilege();
    let result = unsafe { InitiateShutdownW(PCWSTR::null(), PCWSTR::null(), 0, SHUTDOWN_FLAGS(SHUTDOWN_INSTALL_UPDATES | flags), SHUTDOWN_REASON(SHTDN_REASON)) };
    if result != 0 {
        log::warn!("InitiateShutdownW falhou ({result}); seguindo sem instalar");
        spawn("shutdown", &[if flags & SHUTDOWN_RESTART != 0 { "/r" } else { "/s" }, "/t", "0"]);
    }
    true
}

/// Executa a ação. Devolve (deu certo, mensagem).
pub fn run(key: &str) -> (bool, String) {
    let ok = unsafe {
        match key {
            "lock" => LockWorkStation().is_ok(),
            "sleep" => SetSuspendState(0, 0, 0) != 0,
            "hibernate" => SetSuspendState(1, 0, 0) != 0,
            "restart" => {
                spawn("shutdown", &["/r", "/t", "0"]);
                true
            }
            "shutdown" => {
                spawn("shutdown", &["/s", "/t", "0"]);
                true
            }
            "update_restart" => install_updates_then(SHUTDOWN_RESTART),
            "update_shutdown" => install_updates_then(SHUTDOWN_POWEROFF),
            "logoff" => {
                enable_shutdown_privilege();
                ExitWindowsEx(EWX_LOGOFF, SHUTDOWN_REASON(SHTDN_REASON)).is_ok()
            }
            _ => return (false, "Ação desconhecida.".into()),
        }
    };
    if !ok && key == "hibernate" {
        return (false, "A hibernação está desligada neste PC (powercfg /hibernate on liga).".into());
    }
    (ok, if ok { String::new() } else { "O Windows recusou o pedido.".into() })
}

/// Cafeína: impede a tela e o PC de dormir enquanto ligado (vale para a thread que chamou).
pub fn keep_awake(on: bool) -> bool {
    let flags = if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS };
    unsafe { SetThreadExecutionState(flags).0 != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_and_available() {
        let keys = |v: Vec<&PowerAction>| v.iter().map(|a| a.key).collect::<Vec<_>>();
        assert_eq!(keys(matching("reini")), vec!["restart", "update_restart"]);
        assert_eq!(keys(matching("des")), vec!["shutdown", "update_shutdown"]);
        assert!(matching("de").is_empty());
        assert_eq!(matching("energia").len(), 8);
        assert_eq!(available(false).len(), 6);
        assert_eq!(available(true).len(), 8);
        assert_eq!(by_key("lock").unwrap().title, "Bloquear o PC");
    }
}

/// Segundos desde o último toque no teclado/mouse (de qualquer app).
pub fn idle_seconds() -> f64 {
    use windows::Win32::System::SystemInformation::GetTickCount;
    let Some(last) = last_input_tick() else { return 0.0 };
    let now = unsafe { GetTickCount() };
    f64::from(now.wrapping_sub(last)) / 1000.0
}

/// Marca do último toque (muda a cada tecla ou movimento do mouse, mesmo com outro app em foco).
pub fn last_input_tick() -> Option<u32> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
}

/// Algum app pediu a tela acesa agora (vídeo tocando, apresentação)?
pub fn display_required() -> bool {
    use windows::Win32::System::Power::{CallNtPowerInformation, SystemExecutionState};
    let mut state = 0u32;
    let status = unsafe {
        CallNtPowerInformation(SystemExecutionState, None, 0, Some((&mut state as *mut u32).cast()), size_of::<u32>() as u32)
    };
    status.is_ok() && state & ES_DISPLAY_REQUIRED.0 != 0
}

/// Há quanto tempo o Windows ligou (a saudação só aparece logo depois de ligar o PC).
pub fn uptime_seconds() -> f64 {
    use windows::Win32::System::SystemInformation::GetTickCount64;
    unsafe { GetTickCount64() as f64 / 1000.0 }
}

/// Regra pura do bloqueio sozinho.
pub fn should_auto_lock(idle_s: f64, minutes: i64, busy: bool) -> bool {
    minutes > 0 && !busy && idle_s >= minutes as f64 * 60.0
}
