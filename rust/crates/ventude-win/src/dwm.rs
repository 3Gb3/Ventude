//! Barra de título e moldura do Windows 11 combinando com o tema escuro do Ventude.

use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};

fn colorref(rgb: u32) -> COLORREF {
    // 0xRRGGBB -> 0x00BBGGRR
    let (r, g, b) = ((rgb >> 16) & 0xFF, (rgb >> 8) & 0xFF, rgb & 0xFF);
    COLORREF(r | (g << 8) | (b << 16))
}

unsafe fn set<T>(hwnd: HWND, attr: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE, value: &T) {
    let _ = unsafe {
        DwmSetWindowAttribute(hwnd, attr, value as *const T as *const _, std::mem::size_of::<T>() as u32)
    };
}

/// Modo escuro, cor da barra de título e da borda, cantos arredondados.
pub fn style_window(hwnd: isize, caption_rgb: u32, text_rgb: u32, border_rgb: u32) {
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &1i32);
        set(hwnd, DWMWA_CAPTION_COLOR, &colorref(caption_rgb));
        set(hwnd, DWMWA_TEXT_COLOR, &colorref(text_rgb));
        set(hwnd, DWMWA_BORDER_COLOR, &colorref(border_rgb));
        set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
    }
}

/// Posição do cursor na tela (pixels físicos).
pub fn cursor_pos() -> (i32, i32) {
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

/// Ponto de tela -> área cliente da janela (pixels físicos).
pub fn screen_to_client(hwnd: isize, x: i32, y: i32) -> (i32, i32) {
    let mut pt = windows::Win32::Foundation::POINT { x, y };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ScreenToClient(HWND(hwnd as *mut _), &mut pt);
    }
    (pt.x, pt.y)
}

/// Área cliente -> tela (para abrir o menu de contexto pelo teclado).
pub fn client_to_screen(hwnd: isize, x: i32, y: i32) -> (i32, i32) {
    let mut pt = windows::Win32::Foundation::POINT { x, y };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(HWND(hwnd as *mut _), &mut pt);
    }
    (pt.x, pt.y)
}

/// Shift apertado agora (para o menu de contexto estendido).
pub fn shift_down() -> bool {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) < 0 }
}

/// A janela é a que está em primeiro plano?
pub fn is_foreground(hwnd: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize == hwnd }
}

/// Usa o ícone do próprio .exe (recurso 1) na janela: o pequeno (barra de título) e o grande
/// (barra de tarefas e Alt+Tab), nos tamanhos do DPI atual.
pub fn use_exe_icon(hwnd: isize) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
    };
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        for (kind, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
            let side = GetSystemMetrics(metric);
            // MAKEINTRESOURCE(1)
            let id = windows::core::PCWSTR(std::ptr::without_provenance(1)); // MAKEINTRESOURCE(1)
            if let Ok(icon) = LoadImageW(Some(module.into()), id, IMAGE_ICON, side, side, LR_DEFAULTCOLOR) {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
            }
        }
    }
}

// ------------------------------------------------------------------ miniaturas ao vivo (prévias da Doca)

/// Miniatura ao vivo de `source` desenhada pelo DWM dentro de `destination` (janela opaca).
/// Devolve o identificador (0 se o Windows recusar).
pub fn register_thumbnail(destination: isize, source: isize) -> isize {
    unsafe {
        windows::Win32::Graphics::Dwm::DwmRegisterThumbnail(HWND(destination as *mut _), HWND(source as *mut _)).unwrap_or_default()
    }
}

/// Tamanho da janela de origem (pixels).
pub fn thumbnail_size(handle: isize) -> (i32, i32) {
    unsafe { windows::Win32::Graphics::Dwm::DwmQueryThumbnailSourceSize(handle).map(|s| (s.cx, s.cy)).unwrap_or((0, 0)) }
}

/// Coloca a miniatura no retângulo `(left, top, right, bottom)` da janela de destino.
pub fn place_thumbnail(handle: isize, rect: (i32, i32, i32, i32), opacity: u8) {
    use windows::Win32::Graphics::Dwm::{
        DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmUpdateThumbnailProperties,
    };
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: windows::Win32::Foundation::RECT { left: rect.0, top: rect.1, right: rect.2, bottom: rect.3 },
        opacity,
        fVisible: true.into(),
        fSourceClientAreaOnly: false.into(),
        ..Default::default()
    };
    unsafe {
        let _ = DwmUpdateThumbnailProperties(handle, &props);
    }
}

pub fn unregister_thumbnail(handle: isize) {
    if handle != 0 {
        unsafe {
            let _ = windows::Win32::Graphics::Dwm::DwmUnregisterThumbnail(handle);
        }
    }
}

/// Encaixa `source` dentro de `bound` mantendo a proporção.
pub fn fit(source: (i32, i32), bound: (i32, i32)) -> (i32, i32) {
    let (sw, sh) = (source.0.max(1) as f32, source.1.max(1) as f32);
    let scale = (bound.0 as f32 / sw).min(bound.1 as f32 / sh).min(1.0);
    (((sw * scale) as i32).max(1), ((sh * scale) as i32).max(1))
}

/// Cantos arredondados, moldura escura e borda discreta numa janela opaca (Windows 11).
pub fn ink_frame(hwnd: isize, border_rgb: u32) {
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &1i32);
        set(hwnd, DWMWA_BORDER_COLOR, &colorref(border_rgb));
        set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fit_keeps_ratio() {
        assert_eq!(super::fit((1920, 1080), (232, 138)), (232, 130));
        assert_eq!(super::fit((100, 50), (232, 138)), (100, 50));
    }
}
