//! Abrir arquivos, apps, pastas, Terminal, editor e agentes de IA; nomes de tipo e ordenação natural.

use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::UI::Shell::{
    SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHFILEINFOW, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES,
    SHGetFileInfoW, ShellExecuteExW, StrCmpLogicalW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR};

use crate::com::{from_wide, wide};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

fn shell_execute(verb: Option<&str>, file: &str, params: Option<&str>, dir: Option<&str>, hwnd: isize) -> Result<(), String> {
    let verb_w = verb.map(wide);
    let file_w = wide(file);
    let params_w = params.map(wide);
    let dir_w = dir.map(wide);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | if verb == Some("properties") { SEE_MASK_INVOKEIDLIST } else { Default::default() },
        hwnd: windows::Win32::Foundation::HWND(hwnd as *mut _),
        lpVerb: verb_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: params_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpDirectory: dir_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| e.message())
}

/// Abre como um duplo clique no Explorer (arquivo no app padrão, pasta, atalho, `shell:`...).
pub fn open(target: &str, hwnd: isize) -> Result<(), String> {
    let dir = Path::new(target).parent().map(|p| p.to_string_lossy().into_owned());
    shell_execute(None, target, None, dir.as_deref(), hwnd)
}

pub fn run_as_admin(target: &str, hwnd: isize) -> Result<(), String> {
    shell_execute(Some("runas"), target, None, None, hwnd)
}

pub fn properties(target: &str, hwnd: isize) -> Result<(), String> {
    shell_execute(Some("properties"), target, None, None, hwnd)
}

/// O processo `pid` ainda está rodando.
pub fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code).is_ok();
        let _ = CloseHandle(handle);
        ok && code == STILL_ACTIVE.0 as u32
    }
}

/// App da Loja/MSIX pelo AppUserModelID.
pub fn open_app_id(app_id: &str) -> Result<(), String> {
    Command::new("explorer.exe").arg(format!("shell:AppsFolder\\{app_id}")).spawn().map(drop).map_err(|e| e.to_string())
}

/// Explorer do Windows com o item selecionado.
pub fn reveal_in_windows_explorer(path: &str) -> Result<(), String> {
    Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn().map(drop).map_err(|e| e.to_string())
}

pub fn which(name: &str) -> Option<PathBuf> {
    let exts = ["", ".exe", ".cmd", ".bat"];
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            exts.iter().map(|e| dir.join(format!("{name}{e}"))).find(|p| p.is_file())
        })
    })
}

/// Windows Terminal na pasta (ou PowerShell, se o Terminal não estiver instalado).
pub fn open_terminal(folder: &str) -> Result<(), String> {
    if let Some(wt) = which("wt") {
        return Command::new(wt).args(["-d", folder]).spawn().map(drop).map_err(|e| e.to_string());
    }
    let literal = folder.replace('\'', "''");
    Command::new("powershell.exe")
        .args(["-NoExit", "-Command", &format!("Set-Location -LiteralPath '{literal}'")])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(drop)
        .map_err(|e| e.to_string())
}

/// (nome, executável) do Antigravity, Cursor ou VS Code instalados.
pub fn find_editor() -> Option<(&'static str, PathBuf)> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let program_files = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()));
    let candidates: Vec<(&'static str, Option<PathBuf>)> = vec![
        ("Antigravity", Some(local.join(r"Programs\Antigravity\Antigravity.exe"))),
        ("Antigravity", which("antigravity")),
        ("Antigravity", which("agy")),
        ("Cursor", Some(local.join(r"Programs\cursor\Cursor.exe"))),
        ("Cursor", which("cursor")),
        ("VS Code", Some(local.join(r"Programs\Microsoft VS Code\Code.exe"))),
        ("VS Code", Some(program_files.join(r"Microsoft VS Code\Code.exe"))),
        ("VS Code", which("code")),
    ];
    candidates.into_iter().find_map(|(name, path)| path.filter(|p| p.exists()).map(|p| (name, p)))
}

pub fn open_in_editor(folder: &str) -> Result<&'static str, String> {
    let (name, exe) = find_editor().ok_or("Cursor ou VS Code não encontrado")?;
    let quiet = exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    let mut cmd = Command::new(&exe);
    cmd.arg(folder);
    if quiet {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map(|_| name).map_err(|e| e.to_string())
}

/// Agente de IA (Claude Code, Codex...) num terminal dentro da pasta.
pub fn open_agent(folder: &str, command: &str) -> Result<(), String> {
    let cmd = if command.trim().is_empty() { "claude" } else { command.trim() };
    if let Some(wt) = which("wt") {
        return Command::new(wt)
            .args(["-d", folder, "--", "cmd", "/k", cmd])
            .current_dir(folder)
            .spawn()
            .map(drop)
            .map_err(|e| e.to_string());
    }
    Command::new("cmd.exe")
        .args(["/k", cmd])
        .current_dir(folder)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(drop)
        .map_err(|e| e.to_string())
}

/// "Documento de Texto", "Pasta de arquivos", "Imagem PNG"... (o mesmo texto da coluna Tipo do
/// Explorer). Guardado por extensão.
pub fn type_name(name: &str, is_dir: bool) -> String {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let ext = if is_dir {
        "<pasta>".to_string()
    } else {
        Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default()
    };
    let cache = CACHE.get_or_init(Default::default);
    if let Some(found) = cache.lock().ok().and_then(|c| c.get(&ext).cloned()) {
        return found;
    }
    let probe = if is_dir { "pasta".to_string() } else if ext.is_empty() { "arquivo".to_string() } else { format!("x{ext}") };
    let attrs: FILE_FLAGS_AND_ATTRIBUTES = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    let mut info = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            &HSTRING::from(probe),
            attrs,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        )
    } != 0;
    let text = if ok { from_wide(&info.szTypeName) } else { String::new() };
    let text = if text.is_empty() {
        if is_dir { "Pasta".into() } else if ext.is_empty() { "Arquivo".into() } else { format!("Arquivo {}", ext[1..].to_uppercase()) }
    } else {
        text
    };
    if let Ok(mut c) = cache.lock() {
        c.insert(ext, text.clone());
    }
    text
}

/// Ordem natural do Explorer ("arquivo2" antes de "arquivo10").
pub fn compare_logical(a: &str, b: &str) -> std::cmp::Ordering {
    let (wa, wb) = (wide(a), wide(b));
    let r = unsafe { StrCmpLogicalW(PCWSTR(wa.as_ptr()), PCWSTR(wb.as_ptr())) };
    r.cmp(&0)
}

/// Igual a [`compare_logical`], com os textos já em UTF-16 terminado em zero (para ordenar
/// milhares de nomes sem alocar a cada comparação).
pub fn compare_logical_w(a: &[u16], b: &[u16]) -> std::cmp::Ordering {
    debug_assert!(a.last() == Some(&0) && b.last() == Some(&0));
    let r = unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) };
    r.cmp(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_order_and_types() {
        let mut names = vec!["arquivo10", "Arquivo2", "arquivo1"];
        names.sort_by(|a, b| compare_logical(a, b));
        assert_eq!(names, vec!["arquivo1", "Arquivo2", "arquivo10"]);
        assert!(!type_name("x.txt", false).is_empty());
        assert!(!type_name("pasta", true).is_empty());
    }
}
