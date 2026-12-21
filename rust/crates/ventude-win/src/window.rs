//! Janelas dos outros programas: tela cheia de verdade (jogos, vídeos, F11), para a ilha e a
//! Doca saírem da frente. Porta de `system.window_fullscreen` / `fullscreen_app_over`.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::UI::Shell::{QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClassNameW, GetClientRect, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsZoomed, WS_CAPTION,
};

/// Retângulo (esquerda, topo, direita, base) em pixels físicos.
pub type Rect = (i32, i32, i32, i32);

/// Só tela cheia real, nunca janela apenas maximizada: sem a barra do Windows, uma janela
/// maximizada ocupa a tela toda, então maximizada (`IsZoomed`) nunca conta. Fora isso, conta se a
/// área cliente cobre o monitor, ou se a janela não tem barra de título e cobre o monitor.
pub fn is_fullscreen_window(rect: Rect, monitor: Rect, zoomed: bool, style: u32, client: Option<Rect>) -> bool {
    if zoomed {
        return false;
    }
    let covers = |r: Rect| r.0 <= monitor.0 && r.1 <= monitor.1 && r.2 >= monitor.2 && r.3 >= monitor.3;
    if client.is_some_and(covers) {
        return true;
    }
    if style & WS_CAPTION.0 == WS_CAPTION.0 {
        return false;
    }
    covers(rect)
}

/// Jogo em tela cheia exclusiva (D3D) ou modo apresentação?
pub fn exclusive_fullscreen() -> bool {
    matches!(unsafe { SHQueryUserNotificationState() }, Ok(s) if s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE)
}

fn rect(r: RECT) -> Rect {
    (r.left, r.top, r.right, r.bottom)
}

/// A janela está em tela cheia no monitor `monitor`?
pub fn window_fullscreen(hwnd: isize, monitor: Rect) -> bool {
    let handle = HWND(hwnd as *mut _);
    let mut r = RECT::default();
    if hwnd == 0 || unsafe { GetWindowRect(handle, &mut r) }.is_err() {
        return false;
    }
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    if !(monitor.0 <= cx && cx < monitor.2 && monitor.1 <= cy && cy < monitor.3) {
        return false;
    }
    if exclusive_fullscreen() {
        return true;
    }
    let mut c = RECT::default();
    let client = unsafe { GetClientRect(handle, &mut c) }.ok().map(|_| {
        let mut origin = POINT::default();
        let _ = unsafe { ClientToScreen(handle, &mut origin) };
        (origin.x, origin.y, origin.x + c.right - c.left, origin.y + c.bottom - c.top)
    });
    let style = unsafe { GetWindowLongPtrW(handle, GWL_STYLE) } as u32;
    let zoomed = unsafe { IsZoomed(handle) }.as_bool();
    is_fullscreen_window(rect(r), monitor, zoomed, style, client)
}

/// Classe da janela (Progman, Shell_TrayWnd...).
pub fn class_name(hwnd: isize) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(HWND(hwnd as *mut _), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// A janela da frente (de outro programa) está em tela cheia no monitor de `own_hwnd`?
pub fn fullscreen_app_over(own_hwnd: isize) -> bool {
    let front = unsafe { GetForegroundWindow() };
    if front.0.is_null() || front.0 as isize == own_hwnd {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
    if pid == std::process::id() {
        return false; // Lançador, Doca, prévias: janelas do próprio Ventude
    }
    if matches!(class_name(front.0 as isize).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        return false;
    }
    let monitor = unsafe { MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST) };
    if monitor != unsafe { MonitorFromWindow(HWND(own_hwnd as *mut _), MONITOR_DEFAULTTONEAREST) } {
        return false;
    }
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return false;
    }
    window_fullscreen(front.0 as isize, rect(info.rcMonitor))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = (0, 0, 1920, 1080);

    #[test]
    fn maximized_never_counts() {
        assert!(!is_fullscreen_window((-8, -8, 1928, 1088), MONITOR, true, WS_CAPTION.0, Some(MONITOR)));
    }

    #[test]
    fn borderless_or_client_covering() {
        // Jogo sem borda: sem barra de título e cobrindo tudo.
        assert!(is_fullscreen_window(MONITOR, MONITOR, false, 0, None));
        // F11 no navegador: tem barra no estilo, mas a área cliente cobre o monitor.
        assert!(is_fullscreen_window((-8, -8, 1928, 1088), MONITOR, false, WS_CAPTION.0, Some(MONITOR)));
        // Janela grande com barra de título: não.
        assert!(!is_fullscreen_window(MONITOR, MONITOR, false, WS_CAPTION.0, Some((0, 31, 1920, 1080))));
        // Pequena: não.
        assert!(!is_fullscreen_window((100, 100, 800, 600), MONITOR, false, 0, None));
    }
}
