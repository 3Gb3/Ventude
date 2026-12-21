//! COM por thread e textos UTF-16.

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

/// Inicializa o COM nesta thread e desfaz ao sair do escopo.
pub struct ComApartment {
    ole: bool,
    com: bool,
}

impl ComApartment {
    /// STA: o Shell (ícones, menus, operações de arquivo) exige.
    pub fn sta() -> Self {
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok() };
        Self { ole: false, com }
    }

    /// STA com OLE (área de transferência, arrastar e soltar).
    pub fn ole() -> Self {
        let ole = unsafe { OleInitialize(None).is_ok() };
        Self { ole, com: false }
    }

    pub fn mta() -> Self {
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        Self { ole: false, com }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe {
            if self.ole {
                OleUninitialize();
            }
            if self.com {
                CoUninitialize();
            }
        }
    }
}

/// Texto terminado em zero para as APIs `W`.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Lê um `PWSTR` terminado em zero.
///
/// # Safety
/// `ptr` precisa apontar para um texto UTF-16 válido terminado em zero (ou ser nulo).
pub unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
