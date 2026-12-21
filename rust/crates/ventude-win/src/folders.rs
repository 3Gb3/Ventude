//! Pastas conhecidas (com o nome que o Windows mostra), discos e arquivos recentes.

use std::path::PathBuf;

use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_Recent, FOLDERID_Videos, IShellItem, KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderPath,
    SIGDN_NORMALDISPLAY,
};
use windows::core::{GUID, HSTRING, PCWSTR};

use crate::com::{from_wide, wide};

#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    /// Chave estável: desktop, downloads, documents, pictures, music, videos, home.
    pub key: &'static str,
    /// Nome que o Windows mostra ("Área de Trabalho", "Downloads"...).
    pub label: String,
    pub path: PathBuf,
}

fn known_path(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as _));
        text.map(PathBuf::from)
    }
}

/// Nome do item como o Explorer mostra (pastas especiais traduzidas, "Disco Local (C:)").
pub fn display_name(path: &str) -> Option<String> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let raw = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as _));
        text
    }
}

pub fn known_folders() -> Vec<Known> {
    let ids: [(&'static str, &GUID); 7] = [
        ("desktop", &FOLDERID_Desktop),
        ("downloads", &FOLDERID_Downloads),
        ("documents", &FOLDERID_Documents),
        ("pictures", &FOLDERID_Pictures),
        ("music", &FOLDERID_Music),
        ("videos", &FOLDERID_Videos),
        ("home", &FOLDERID_Profile),
    ];
    ids.iter()
        .filter_map(|(key, id)| {
            let path = known_path(id)?;
            let label = display_name(&path.to_string_lossy()).unwrap_or_else(|| {
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            });
            Some(Known { key, label, path })
        })
        .collect()
}

pub fn recent_dir() -> Option<PathBuf> {
    known_path(&FOLDERID_Recent)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    /// "C:\"
    pub root: String,
    /// "Disco Local (C:)"
    pub label: String,
    pub total: u64,
    pub free: u64,
    /// fixed | removable | network | cdrom | ram | unknown
    pub kind: &'static str,
}

impl Drive {
    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { 1.0 - self.free as f32 / self.total as f32 }
    }
}

pub fn drives() -> Vec<Drive> {
    let mut buf = [0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    let mut out = Vec::new();
    for root in buf[..len.min(buf.len())].split(|&c| c == 0).filter(|s| !s.is_empty()) {
        let root = String::from_utf16_lossy(root);
        let w = wide(&root);
        let kind = match unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } {
            2 => "removable",
            3 => "fixed",
            4 => "network",
            5 => "cdrom",
            6 => "ram",
            _ => "unknown",
        };
        let (mut free, mut total) = (0u64, 0u64);
        let ok = unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), None, Some(&mut total), Some(&mut free)) }.is_ok();
        if !ok && kind == "cdrom" {
            continue; // leitor vazio
        }
        let label = display_name(&root).unwrap_or_else(|| {
            let mut name = [0u16; MAX_PATH as usize + 1];
            let _ = unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut name), None, None, None, None) };
            let name = from_wide(&name);
            let letter = root.trim_end_matches('\\');
            if name.is_empty() { format!("Disco ({letter})") } else { format!("{name} ({letter})") }
        });
        out.push(Drive { root, label, total, free, kind });
    }
    out
}

/// Itens da pasta Aplicativos (`shell:AppsFolder`): (nome, AppID). É o que o `Get-StartApps` do
/// PowerShell lista, sem abrir o PowerShell. Precisa do COM iniciado na thread.
pub fn apps_folder() -> Vec<(String, String)> {
    use windows::Win32::UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, SHGetKnownFolderItem, SIGDN_PARENTRELATIVEPARSING};
    let mut out = Vec::new();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else { return out };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut batch = [None];
            let mut fetched = 0u32;
            if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = batch[0].take() else { break };
            let read = |sigdn| {
                item.GetDisplayName(sigdn).ok().map(|p| {
                    let text = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    text
                })
            };
            if let (Some(name), Some(id)) = (read(SIGDN_NORMALDISPLAY), read(SIGDN_PARENTRELATIVEPARSING)) {
                out.push((name, id));
            }
        }
    }
    out
}
