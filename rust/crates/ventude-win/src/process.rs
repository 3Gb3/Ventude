//! Processos em execução: nome, PID, linha de comando e portas TCP em escuta. Direto pela API do
//! Windows (o Python precisava do PowerShell para a linha de comando e as portas).

use std::collections::BTreeSet;

use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{CloseHandle, HANDLE, UNICODE_STRING};
use windows::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, MIB_TCP6TABLE_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::core::{HSTRING, PWSTR};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub threads: u32,
}

/// Todos os processos (foto do momento).
pub fn list() -> Vec<ProcessInfo> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                out.push(ProcessInfo {
                    pid: entry.th32ProcessID,
                    parent: entry.th32ParentProcessID,
                    name: String::from_utf16_lossy(&entry.szExeFile[..len]),
                    threads: entry.cntThreads,
                });
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Linha de comando de um processo (do mesmo usuário ou com permissão de leitura).
pub fn command_line(pid: u32) -> Option<String> {
    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut size = 0u32;
        let _ = NtQueryInformationProcess(handle, ProcessCommandLineInformation, std::ptr::null_mut(), 0, &mut size);
        let mut result = None;
        if size as usize >= size_of::<UNICODE_STRING>() {
            // Buffer alinhado para o UNICODE_STRING do começo.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let status = NtQueryInformationProcess(handle, ProcessCommandLineInformation, buf.as_mut_ptr().cast(), size, &mut size);
            if status.is_ok() {
                let text = &*(buf.as_ptr() as *const UNICODE_STRING);
                if !text.Buffer.is_null() {
                    let chars = std::slice::from_raw_parts(text.Buffer.0, text.Length as usize / 2);
                    result = Some(String::from_utf16_lossy(chars));
                }
            }
        }
        let _ = CloseHandle(handle);
        result
    }
}

/// Portas TCP em escuta, por PID (IPv4 e IPv6).
pub fn listening_ports(pid: u32) -> Vec<u16> {
    let mut ports = BTreeSet::new();
    for family in [AF_INET.0 as u32, AF_INET6.0 as u32] {
        unsafe {
            let mut size = 0u32;
            let _ = GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_PID_LISTENER, 0);
            if size == 0 {
                continue;
            }
            let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
            if GetExtendedTcpTable(Some(buf.as_mut_ptr().cast()), &mut size, false, family, TCP_TABLE_OWNER_PID_LISTENER, 0) != 0 {
                continue;
            }
            if family == AF_INET.0 as u32 {
                let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
                let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
                for row in rows.iter().filter(|r| r.dwOwningPid == pid) {
                    ports.insert(u16::from_be((row.dwLocalPort & 0xFFFF) as u16));
                }
            } else {
                let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
                let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
                for row in rows.iter().filter(|r| r.dwOwningPid == pid) {
                    ports.insert(u16::from_be((row.dwLocalPort & 0xFFFF) as u16));
                }
            }
        }
    }
    ports.into_iter().filter(|p| *p > 0).collect()
}

/// Caminho do .exe de um processo (vazio se não der para abrir).
pub fn image_path(pid: u32) -> String {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        if ok { String::from_utf16_lossy(&buf[..len as usize]) } else { String::new() }
    }
}

/// "Descrição do arquivo" das propriedades do .exe.
pub fn exe_description(path: &str) -> String {
    unsafe {
        let file = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return String::new();
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).is_err() {
            return String::new();
        }
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs = vec![(0x0409u16, 0x04B0u16), (0x0416, 0x04B0), (0x0409, 0x04E4)];
        if VerQueryValueW(data.as_ptr().cast(), &HSTRING::from("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() && len >= 4 {
            let pairs = std::slice::from_raw_parts(ptr as *const u16, (len / 2) as usize);
            langs.splice(0..0, pairs.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])));
        }
        for (lang, page) in langs {
            let key = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription"));
            if VerQueryValueW(data.as_ptr().cast(), &key, &mut ptr, &mut len).as_bool() && len > 1 {
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize - 1));
                let text = text.trim_end_matches('\0').trim().to_string();
                if !text.is_empty() {
                    return text;
                }
            }
        }
        String::new()
    }
}

const GENERIC_DESCRIPTIONS: &[&str] = &["", "application", "aplicativo", "app"];

/// Nome amigável do app pelo caminho do .exe: descrição do arquivo ou o nome sem ".exe".
pub fn app_name(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let clean = path.replace('#', "\\");
    let stem = std::path::Path::new(&clean).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut description = if std::path::Path::new(path).exists() { exe_description(path) } else { String::new() };
    if GENERIC_DESCRIPTIONS.contains(&description.to_lowercase().as_str()) || description.chars().count() > 40 {
        description.clear();
    }
    if !description.is_empty() {
        return description;
    }
    let mut chars = stem.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_itself() {
        let me = std::process::id();
        let all = list();
        assert!(all.iter().any(|p| p.pid == me));
        let line = command_line(me).unwrap();
        assert!(line.to_lowercase().contains("ventude_win"));
        // Uma porta em escuta deste processo aparece na tabela.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(listening_ports(me).contains(&port));
    }
}
