//! Janela escondida do Ventude: recebe o atalho global (Ctrl + Alt + Espaço) e os cliques no ícone
//! da bandeja. Fica na thread da interface, então o laço da `ventude-surface` já entrega as
//! mensagens dela.

use std::cell::RefCell;
use std::rc::Rc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_SPACE};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const WM_TRAY: u32 = WM_APP + 0x61;
const HOTKEY_ID: i32 = 0x5644; // "VD"
const TRAY_ID: u32 = 1;
/// `NIN_SELECT | NINF_KEY` (Enter no ícone pelo teclado).
const NIN_KEYSELECT: u32 = NIN_SELECT | 0x1;
pub const HOTKEY_LABEL: &str = "Ctrl + Alt + Espaço";

#[derive(Debug, Clone, Copy)]
pub enum HostEvent {
    Hotkey,
    /// Clique (ou Enter) no ícone da bandeja.
    TrayOpen,
    /// Botão direito no ícone: menu em (x, y) físicos.
    TrayMenu(i32, i32),
}

type EventHook = Rc<dyn Fn(HostEvent)>;

thread_local! {
    static HOOK: RefCell<Option<EventHook>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static TRAY_TIP: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub struct Host {
    hwnd: HWND,
    hotkey: std::cell::Cell<bool>,
    tray: std::cell::Cell<bool>,
}

fn emit(event: HostEvent) {
    if let Some(hook) = HOOK.with(|h| h.borrow().clone()) {
        // Fora do tratamento da mensagem: o gancho mexe em janelas do Slint.
        slint::Timer::single_shot(std::time::Duration::ZERO, move || hook(event));
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY if wparam.0 as i32 == HOTKEY_ID => {
            emit(HostEvent::Hotkey);
            LRESULT(0)
        }
        WM_TRAY => {
            // NOTIFYICON_VERSION_4: evento no LOWORD do lParam, âncora (x, y) no wParam.
            let event = (lparam.0 & 0xFFFF) as u32;
            let x = (wparam.0 & 0xFFFF) as i16 as i32;
            let y = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            match event {
                NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONUP => emit(HostEvent::TrayOpen),
                WM_CONTEXTMENU | WM_RBUTTONUP => {
                    let mut p = POINT { x, y };
                    if x == 0 && y == 0 {
                        let _ = unsafe { GetCursorPos(&mut p) };
                    }
                    emit(HostEvent::TrayMenu(p.x, p.y));
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ if msg != 0 && msg == TASKBAR_CREATED.with(|t| t.get()) => {
            // O Explorer reiniciou: o ícone some e precisa voltar.
            if let Some(tip) = TRAY_TIP.with(|t| t.borrow().clone()) {
                notify(hwnd, NIM_ADD, &tip);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn icon() -> HICON {
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return HICON::default() };
        let size = GetSystemMetrics(SM_CXSMICON);
        // Recurso 1 do .exe (ventude.rc).
        LoadImageW(Some(instance.into()), PCWSTR(std::ptr::dangling::<u16>()), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .unwrap_or_default()
    }
}

fn notify(hwnd: HWND, message: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE, tip: &str) -> bool {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon(),
        ..Default::default()
    };
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *slot = unit;
    }
    let ok = unsafe { Shell_NotifyIconW(message, &data) }.as_bool();
    if ok && message == NIM_ADD {
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) };
    }
    ok
}

impl Host {
    pub fn create(hook: impl Fn(HostEvent) + 'static) -> Option<Self> {
        HOOK.with(|h| *h.borrow_mut() = Some(Rc::new(hook)));
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class = w!("VentudeHost");
            let wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: instance.into(), lpszClassName: class, ..Default::default() };
            RegisterClassExW(&wc);
            TASKBAR_CREATED.with(|t| t.set(RegisterWindowMessageW(w!("TaskbarCreated"))));
            // Janela comum escondida (não "message-only"): só assim recebe o TaskbarCreated.
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("Ventude"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance.into()), None).ok()?;
            Some(Self { hwnd, hotkey: false.into(), tray: false.into() })
        }
    }

    /// Liga ou desliga o atalho global; `false` se outro programa já usa a combinação.
    pub fn set_hotkey(&self, on: bool) -> bool {
        unsafe {
            if on && !self.hotkey.get() {
                let ok = RegisterHotKey(Some(self.hwnd), HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32).is_ok();
                if !ok {
                    log::info!("Atalho {HOTKEY_LABEL} já está em uso por outro programa");
                }
                self.hotkey.set(ok);
            } else if !on && self.hotkey.get() {
                let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_ID);
                self.hotkey.set(false);
            }
        }
        self.hotkey.get()
    }

    /// Mostra o ícone da bandeja (ou só troca a dica, se já estiver lá).
    pub fn set_tray(&self, tip: &str) {
        TRAY_TIP.with(|t| *t.borrow_mut() = Some(tip.to_string()));
        if self.tray.get() {
            notify(self.hwnd, NIM_MODIFY, tip);
        } else {
            self.tray.set(notify(self.hwnd, NIM_ADD, tip));
        }
    }

    /// Balão do Windows saindo do ícone da bandeja (vai para a central de notificações).
    pub fn balloon(&self, title: &str, text: &str) {
        if !self.tray.get() {
            return;
        }
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_USER | NIIF_LARGE_ICON,
            hBalloonIcon: icon(),
            ..Default::default()
        };
        for (slot, unit) in data.szInfoTitle.iter_mut().zip(title.encode_utf16().take(63)) {
            *slot = unit;
        }
        for (slot, unit) in data.szInfo.iter_mut().zip(text.encode_utf16().take(255)) {
            *slot = unit;
        }
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    pub fn remove_tray(&self) {
        TRAY_TIP.with(|t| t.borrow_mut().take());
        if self.tray.replace(false) {
            notify(self.hwnd, NIM_DELETE, "");
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.set_hotkey(false);
        self.remove_tray();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
