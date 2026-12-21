//! Texto na área de transferência ("Copiar como caminho").

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;

pub fn set_text(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // Outro app pode estar com a área de transferência aberta por um instante.
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if !opened {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = (|| {
            let global: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
            let ptr = GlobalLock(global) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(global));
                return None;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(global);
            if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(global.0))).is_err() {
                let _ = GlobalFree(Some(global));
                return None;
            }
            Some(())
        })()
        .is_some();
        let _ = CloseClipboard();
        ok
    }
}

use windows::Win32::System::DataExchange::{GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, RegisterClipboardFormatW};
use windows::Win32::System::Memory::GlobalSize;
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows_core::HSTRING;

/// Copia arquivos (CF_HDROP), para colar no Explorer, no e-mail ou em outro app.
pub fn set_files(paths: &[String]) -> bool {
    if paths.is_empty() || !open() {
        return false;
    }
    // DROPFILES (20 bytes, fWide = 1) + caminhos em UTF-16 separados por \0 e terminados em \0\0.
    let mut wide: Vec<u16> = Vec::new();
    for p in paths {
        wide.extend(p.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    unsafe {
        let _ = EmptyClipboard();
        let ok = (|| {
            let bytes = 20 + wide.len() * 2;
            let global: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes).ok()?;
            let ptr = GlobalLock(global) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(global));
                return None;
            }
            std::ptr::write_bytes(ptr, 0, 20);
            std::ptr::copy_nonoverlapping(20u32.to_le_bytes().as_ptr(), ptr, 4);
            std::ptr::copy_nonoverlapping(1u32.to_le_bytes().as_ptr(), ptr.add(16), 4);
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr.add(20), wide.len() * 2);
            let _ = GlobalUnlock(global);
            if SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(global.0))).is_err() {
                let _ = GlobalFree(Some(global));
                return None;
            }
            Some(())
        })()
        .is_some();
        let _ = CloseClipboard();
        ok
    }
}

/// Muda a cada cópia (qualquer app): basta comparar para saber se há algo novo.
pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// O que está na área de transferência agora.
#[derive(Debug, Default, Clone)]
pub struct Clip {
    pub files: Vec<String>,
    pub text: Option<String>,
    /// (largura, altura, RGBA)
    pub image: Option<(u32, u32, Vec<u8>)>,
    /// O app que copiou pediu para ficar fora de históricos (gerenciadores de senha, o mesmo que o
    /// Win + V respeita).
    pub private: bool,
}

fn format_id(name: &str) -> u32 {
    unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
}

fn open() -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    false
}

unsafe fn global_bytes(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format).ok()?;
        let global = HGLOBAL(handle.0);
        let size = GlobalSize(global);
        let ptr = GlobalLock(global) as *const u8;
        if ptr.is_null() || size == 0 {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(global);
        Some(bytes)
    }
}

/// Lê arquivos, texto e imagem (CF_DIB de 24 ou 32 bits). `None` se não deu para abrir.
pub fn read() -> Option<Clip> {
    if !open() {
        return None;
    }
    let mut clip = Clip::default();
    unsafe {
        let private = ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"].iter().any(|n| IsClipboardFormatAvailable(format_id(n)).is_ok());
        let history = format_id("CanIncludeInClipboardHistory");
        let no_history = IsClipboardFormatAvailable(history).is_ok() && global_bytes(history).is_some_and(|b| b.len() >= 4 && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0);
        clip.private = private || no_history;
        if !clip.private {
            if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok()
                && let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32)
            {
                let drop = HDROP(handle.0);
                let count = DragQueryFileW(drop, u32::MAX, None);
                for i in 0..count {
                    let len = DragQueryFileW(drop, i, None) as usize;
                    let mut buf = vec![0u16; len + 1];
                    DragQueryFileW(drop, i, Some(&mut buf));
                    clip.files.push(crate::com::from_wide(&buf));
                }
            }
            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok()
                && let Some(bytes) = global_bytes(CF_UNICODETEXT.0 as u32)
            {
                let wide: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                clip.text = Some(String::from_utf16_lossy(&wide));
            }
            if clip.files.is_empty() && IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() {
                clip.image = global_bytes(CF_DIB.0 as u32).and_then(|b| dib_to_rgba(&b));
            }
        }
        let _ = CloseClipboard();
    }
    Some(clip)
}

/// BITMAPINFOHEADER (+ máscaras) + pixels de baixo para cima -> RGBA de cima para baixo.
pub fn dib_to_rgba(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let u32_at = |o: usize| dib.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let header = u32_at(0)? as usize;
    let width = u32_at(4)? as i32;
    let height = u32_at(8)? as i32;
    let bits = u16::from_le_bytes([*dib.get(14)?, *dib.get(15)?]);
    let compression = u32_at(16)?;
    if width <= 0 || height == 0 || !(bits == 24 || bits == 32) || !(compression == 0 || compression == 3) || width > 16384 || height.abs() > 16384 {
        return None;
    }
    let colors_extra = if compression == 3 && header == 40 { 12 } else { 0 };
    let start = header + colors_extra;
    let stride = (width as usize * bits as usize).div_ceil(32) * 4;
    let rows = height.unsigned_abs() as usize;
    let pixels = dib.get(start..start + stride * rows)?;
    let mut out = vec![0u8; width as usize * rows * 4];
    let mut any_alpha = false;
    for y in 0..rows {
        let src_row = if height > 0 { rows - 1 - y } else { y };
        let row = &pixels[src_row * stride..];
        for x in 0..width as usize {
            let (b, g, r, a) = if bits == 32 { (row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]) } else { (row[x * 3], row[x * 3 + 1], row[x * 3 + 2], 255) };
            any_alpha |= bits == 32 && a != 0;
            let o = (y * width as usize + x) * 4;
            out[o..o + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    // Muitos apps mandam 32 bits com o alfa zerado: aí é tudo opaco.
    if bits == 32 && !any_alpha {
        out.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    }
    Some((width as u32, rows as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_24_bits_bottom_up() {
        // 2x1, 24 bits: azul, vermelho (BGR), linha com 8 bytes (múltiplo de 4).
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 2;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 24;
        dib.extend_from_slice(&[255, 0, 0, 0, 0, 255, 0, 0]);
        let (w, h, rgba) = dib_to_rgba(&dib).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&rgba, &[0, 0, 255, 255, 255, 0, 0, 255]);
    }
}
