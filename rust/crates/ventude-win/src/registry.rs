//! Leitura e escrita simples no registro (HKCU/HKLM).

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_BINARY, REG_DWORD, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
    RRF_RT_REG_QWORD, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
};
use windows::core::HSTRING;

pub use windows::Win32::System::Registry::HKEY as Root;
pub const HKCU: HKEY = HKEY_CURRENT_USER;
pub const HKLM: HKEY = HKEY_LOCAL_MACHINE;

fn get(root: HKEY, key: &str, value: &str, flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let mut len = 0u32;
    unsafe {
        if RegGetValueW(root, &k, &v, flags, None, None, Some(&mut len)).is_err() {
            return None;
        }
        let mut data = vec![0u8; len as usize];
        if RegGetValueW(root, &k, &v, flags, None, Some(data.as_mut_ptr().cast()), Some(&mut len)).is_err() {
            return None;
        }
        data.truncate(len as usize);
        Some(data)
    }
}

pub fn binary(root: HKEY, key: &str, value: &str) -> Option<Vec<u8>> {
    get(root, key, value, RRF_RT_REG_BINARY)
}

pub fn dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
    get(root, key, value, RRF_RT_REG_DWORD).and_then(|d| d.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
}

pub fn qword(root: HKEY, key: &str, value: &str) -> Option<u64> {
    get(root, key, value, RRF_RT_REG_QWORD).and_then(|d| d.get(..8).map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])))
}

pub fn string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let data = get(root, key, value, RRF_RT_REG_SZ)?;
    let wide: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    Some(String::from_utf16_lossy(&wide))
}

fn set(root: HKEY, key: &str, value: &str, kind: u32, data: &[u8]) -> bool {
    unsafe { RegSetKeyValueW(root, &HSTRING::from(key), &HSTRING::from(value), kind, Some(data.as_ptr().cast()), data.len() as u32).is_ok() }
}

pub fn set_binary(root: HKEY, key: &str, value: &str, data: &[u8]) -> bool {
    set(root, key, value, REG_BINARY.0, data)
}

pub fn set_dword(root: HKEY, key: &str, value: &str, data: u32) -> bool {
    set(root, key, value, REG_DWORD.0, &data.to_le_bytes())
}

pub fn set_string(root: HKEY, key: &str, value: &str, data: &str) -> bool {
    let bytes: Vec<u8> = data.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    set(root, key, value, REG_SZ.0, &bytes)
}

/// A chave existe (na visão de 64 bits)?
pub fn key_exists(root: HKEY, key: &str) -> bool {
    let mut out = HKEY::default();
    unsafe {
        let ok = RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_READ | KEY_WOW64_64KEY, &mut out).is_ok();
        if ok {
            let _ = RegCloseKey(out);
        }
        ok
    }
}

/// Apaga um valor (não existir já conta como apagado).
pub fn delete_value(root: HKEY, key: &str, value: &str) -> bool {
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let result = unsafe { RegDeleteKeyValueW(root, &k, &v) };
    result.is_ok() || result == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND
}

/// Nomes das subchaves (uma volta só; chave inexistente vira lista vazia).
pub fn subkeys(root: HKEY, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut handle = HKEY::default();
    unsafe {
        if RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_READ, &mut handle).is_err() {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            if RegEnumKeyExW(handle, index, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
            index += 1;
        }
        let _ = RegCloseKey(handle);
    }
    out
}
