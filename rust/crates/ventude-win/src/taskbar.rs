//! Janelas abertas (como no Alt + Tab) e a barra de tarefas do Windows: listar, trazer para a frente,
//! minimizar, fechar, ícone e AppUserModelID; esconder/restaurar a barra do Windows e reservar a
//! área útil embaixo para a Doca. Porta de `services/taskbar.py` e de `winutil.force_foreground`.

use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{ABM_GETSTATE, ABM_SETSTATE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, DestroyIcon, EnumChildWindows, EnumWindows, FindWindowW, GCLP_HICON, GW_OWNER,
    GWL_EXSTYLE, GetClassLongPtrW, GetClassNameW, GetForegroundWindow, GetIconInfo, GetShellWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HICON, ICON_BIG,
    ICON_SMALL2, ICONINFO, IsIconic, IsWindow, IsWindowVisible, IsZoomed, PostMessageW, SMTO_ABORTIFHUNG, SPI_SETWORKAREA,
    SPIF_SENDCHANGE, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageTimeoutW, SetForegroundWindow, ShowWindow, ShowWindowAsync, SwitchToThisWindow, SystemParametersInfoW,
    WM_CLOSE, WM_GETICON, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, GUID, PCWSTR, w};

use crate::icons::Rgba;

pub type Rect = (i32, i32, i32, i32);

const TASKBAR_CLASSES: [&str; 2] = ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"];
const SKIP_CLASSES: [&str; 7] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "Windows.Internal.Shell.TabProxyWindow",
];
const ABS_AUTOHIDE: u32 = 0x1;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
    pub exe: String,
    pub minimized: bool,
    pub maximized: bool,
    pub foreground: bool,
    /// AppUserModelID (quando o app define), para agrupar como o Windows.
    pub app_id: String,
    /// Retângulo físico do monitor onde a janela está (esquerda, topo, direita, baixo).
    pub monitor: Rect,
}

fn h(hwnd: isize) -> HWND {
    HWND(hwnd as *mut _)
}

pub fn class_name(hwnd: isize) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h(hwnd), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn title(hwnd: isize) -> String {
    let len = unsafe { GetWindowTextLengthW(h(hwnd)) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = unsafe { GetWindowTextW(h(hwnd), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn pid_of(hwnd: isize) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h(hwnd), Some(&mut pid)) };
    pid
}

fn cloaked(hwnd: isize) -> bool {
    let mut value = 0u32;
    let ok = unsafe {
        DwmGetWindowAttribute(h(hwnd), DWMWA_CLOAKED, &mut value as *mut _ as *mut _, std::mem::size_of::<u32>() as u32)
    };
    ok.is_ok() && value != 0
}

/// As regras do Alt + Tab para saber se uma janela é "de aplicativo".
#[allow(clippy::too_many_arguments)]
pub fn is_app_window(visible: bool, title: &str, owner: isize, exstyle: u32, cloaked: bool, class: &str, pid: u32, own_pid: u32) -> bool {
    if !visible || title.is_empty() || owner != 0 || cloaked || SKIP_CLASSES.contains(&class) || pid == own_pid {
        return false;
    }
    let (tool, app, noactivate) = (WS_EX_TOOLWINDOW.0, WS_EX_APPWINDOW.0, WS_EX_NOACTIVATE.0);
    if exstyle & tool != 0 && exstyle & app == 0 {
        return false;
    }
    !(exstyle & noactivate != 0 && exstyle & app == 0)
}

fn all_windows() -> Vec<isize> {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<isize>) };
        out.push(hwnd.0 as isize);
        BOOL(1)
    }
    let mut out: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Apps da Loja ficam dentro do ApplicationFrameHost: o processo real é o da janela CoreWindow.
fn uwp_pid(frame: isize) -> u32 {
    struct Search {
        frame_pid: u32,
        found: u32,
    }
    unsafe extern "system" fn child(hwnd: HWND, data: LPARAM) -> BOOL {
        let s = unsafe { &mut *(data.0 as *mut Search) };
        let hwnd = hwnd.0 as isize;
        if class_name(hwnd) == "Windows.UI.Core.CoreWindow" {
            let pid = pid_of(hwnd);
            if pid != 0 && pid != s.frame_pid {
                s.found = pid;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut s = Search { frame_pid: pid_of(frame), found: 0 };
    unsafe {
        let _ = EnumChildWindows(Some(h(frame)), Some(child), LPARAM(&mut s as *mut _ as isize));
    }
    if s.found != 0 { s.found } else { s.frame_pid }
}

pub fn window_monitor(hwnd: isize) -> Rect {
    unsafe {
        let mon = MonitorFromWindow(h(hwnd), MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if mon.is_invalid() || !GetMonitorInfoW(mon, &mut info).as_bool() {
            return (0, 0, 0, 0);
        }
        rect(info.rcMonitor)
    }
}

fn rect(r: RECT) -> Rect {
    (r.left, r.top, r.right, r.bottom)
}

/// Retângulo visual (sem a borda invisível do Windows 10/11).
pub fn visual_rect(hwnd: isize) -> Rect {
    unsafe {
        let mut r = RECT::default();
        let ok = DwmGetWindowAttribute(h(hwnd), DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
        if ok.is_ok() && r.right > r.left && r.bottom > r.top {
            return rect(r);
        }
        let _ = GetWindowRect(h(hwnd), &mut r);
        rect(r)
    }
}

/// Janelas reais abertas (como no Alt + Tab), da mais recente para a mais antiga. Precisa de COM
/// na thread para o AppUserModelID.
pub fn list_windows(own_pid: u32) -> Vec<WindowInfo> {
    let foreground = unsafe { GetForegroundWindow() }.0 as isize;
    let mut out = Vec::new();
    let mut paths: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    for hwnd in all_windows() {
        let visible = unsafe { IsWindowVisible(h(hwnd)) }.as_bool();
        if !visible {
            continue;
        }
        let title = title(hwnd);
        if title.is_empty() {
            continue;
        }
        let class = class_name(hwnd);
        let mut pid = pid_of(hwnd);
        let owner = unsafe { GetWindow(h(hwnd), GW_OWNER) }.map(|o| o.0 as isize).unwrap_or(0);
        let exstyle = unsafe { GetWindowLongPtrW(h(hwnd), GWL_EXSTYLE) } as u32;
        if !is_app_window(visible, &title, owner, exstyle, cloaked(hwnd), &class, pid, own_pid) {
            continue;
        }
        if class == "ApplicationFrameWindow" {
            pid = uwp_pid(hwnd);
        }
        let exe = paths.entry(pid).or_insert_with(|| crate::process::image_path(pid)).clone();
        out.push(WindowInfo {
            hwnd,
            title,
            pid,
            exe,
            minimized: unsafe { IsIconic(h(hwnd)) }.as_bool(),
            maximized: unsafe { IsZoomed(h(hwnd)) }.as_bool(),
            foreground: hwnd == foreground,
            app_id: window_app_id(hwnd),
            monitor: window_monitor(hwnd),
        });
    }
    out
}

/// AppUserModelID da janela (o que o Windows usa para agrupar na barra). Vazio quando o app não define.
pub fn window_app_id(hwnd: isize) -> String {
    const PKEY_APP_USER_MODEL_ID: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };
    unsafe {
        let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(h(hwnd)) else { return String::new() };
        let Ok(value) = store.GetValue(&PKEY_APP_USER_MODEL_ID) else { return String::new() };
        match PropVariantToStringAlloc(&value) {
            Ok(text) => {
                let s = text.to_string().unwrap_or_default();
                windows::Win32::System::Com::CoTaskMemFree(Some(text.0 as *const _));
                s
            }
            Err(_) => String::new(),
        }
    }
}

/// Ícone da janela (pixels), sem esperar janelas travadas.
pub fn window_icon(hwnd: isize) -> Option<Rgba> {
    unsafe {
        let mut result = 0usize;
        let mut icon = HICON::default();
        for kind in [ICON_BIG, ICON_SMALL2] {
            let ok = SendMessageTimeoutW(h(hwnd), WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, 80, Some(&mut result));
            if ok.0 != 0 && result != 0 {
                icon = HICON(result as *mut _);
                break;
            }
        }
        if icon.is_invalid() {
            icon = HICON(GetClassLongPtrW(h(hwnd), GCLP_HICON) as *mut _);
        }
        if icon.is_invalid() {
            return None;
        }
        icon_rgba(icon)
    }
}

/// Pixels de um HICON (não destrói o ícone).
pub fn icon_rgba(icon: HICON) -> Option<Rgba> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let out = crate::icons::bitmap_rgba(info.hbmColor);
        let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        out
    }
}

/// Destrói um HICON que o chamador criou.
pub fn destroy_icon(icon: HICON) {
    unsafe {
        let _ = DestroyIcon(icon);
    }
}

/// Traz a janela para a frente mesmo com outro app em foco (trava de primeiro plano).
pub fn activate(hwnd: isize) -> bool {
    unsafe {
        let hw = h(hwnd);
        if IsIconic(hw).as_bool() {
            let _ = ShowWindow(hw, SW_RESTORE);
        }
        let foreground = GetForegroundWindow();
        if foreground == hw {
            return true;
        }
        let mine = GetCurrentThreadId();
        let theirs = if foreground.is_invalid() { 0 } else { GetWindowThreadProcessId(foreground, None) };
        let attached = theirs != 0 && theirs != mine && AttachThreadInput(theirs, mine, true).as_bool();
        let _ = BringWindowToTop(hw);
        let mut ok = SetForegroundWindow(hw).as_bool();
        if attached {
            let _ = SetActiveWindow(hw);
            let _ = SetFocus(Some(hw));
            let _ = AttachThreadInput(theirs, mine, false);
        }
        if !ok {
            SwitchToThisWindow(hw, true);
            ok = GetForegroundWindow() == hw;
        }
        ok
    }
}

pub fn minimize(hwnd: isize) {
    unsafe {
        let _ = ShowWindow(h(hwnd), SW_MINIMIZE);
    }
}

pub fn toggle_maximize(hwnd: isize) {
    unsafe {
        let zoomed = IsZoomed(h(hwnd)).as_bool();
        let _ = ShowWindow(h(hwnd), if zoomed { SW_RESTORE } else { SW_MAXIMIZE });
    }
}

pub fn close(hwnd: isize) {
    unsafe {
        let _ = PostMessageW(Some(h(hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

pub fn foreground() -> isize {
    unsafe { GetForegroundWindow() }.0 as isize
}

pub fn is_window(hwnd: isize) -> bool {
    unsafe { IsWindow(Some(h(hwnd))) }.as_bool()
}

/// A janela em primeiro plano está maximizada (ou cobre o monitor todo) neste monitor?
pub fn covering_window(monitor: Rect, own_pid: u32) -> bool {
    let hwnd = foreground();
    if hwnd == 0 || pid_of(hwnd) == own_pid || SKIP_CLASSES.contains(&class_name(hwnd).as_str()) {
        return false;
    }
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h(hwnd), &mut r);
    }
    let (left, top, right, bottom) = monitor;
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    if !(left <= cx && cx < right && top <= cy && cy < bottom) {
        return false;
    }
    if unsafe { IsZoomed(h(hwnd)) }.as_bool() {
        return true;
    }
    r.left <= left && r.top <= top && r.right >= right && r.bottom >= bottom
}

/// Tela cheia de verdade (jogo, vídeo): a janela da frente cobre o monitor todo sem estar só
/// maximizada. Maximizada a Doca desvia, mas o mouse na borda ainda a traz.
pub fn is_fullscreen(monitor: Rect, own_pid: u32) -> bool {
    let hwnd = foreground();
    if hwnd == 0 || unsafe { IsZoomed(h(hwnd)) }.as_bool() {
        return false;
    }
    covering_window(monitor, own_pid)
}

/// Retângulo da janela ativa e do monitor dela, se ela estiver de pé (não minimizada, não nossa).
pub fn foreground_rect(own_pid: u32) -> Option<(Rect, Rect)> {
    let hwnd = foreground();
    if hwnd == 0 || !unsafe { IsWindowVisible(h(hwnd)) }.as_bool() || unsafe { IsIconic(h(hwnd)) }.as_bool() {
        return None;
    }
    if pid_of(hwnd) == own_pid || SKIP_CLASSES.contains(&class_name(hwnd).as_str()) {
        return None;
    }
    let mon = window_monitor(hwnd);
    (mon != (0, 0, 0, 0)).then(|| (visual_rect(hwnd), mon))
}

// ------------------------------------------------------------------ barra do Windows

/// Barras de tarefas do Windows (a principal primeiro), só as do Explorer.
pub fn taskbar_windows() -> Vec<isize> {
    let shell = unsafe { GetShellWindow() }.0 as isize;
    let shell_pid = if shell != 0 { pid_of(shell) } else { 0 };
    let (mut primary, mut secondary) = (Vec::new(), Vec::new());
    for hwnd in all_windows() {
        let class = class_name(hwnd);
        if !TASKBAR_CLASSES.contains(&class.as_str()) || (shell_pid != 0 && pid_of(hwnd) != shell_pid) {
            continue;
        }
        if class == TASKBAR_CLASSES[0] { primary.push(hwnd) } else { secondary.push(hwnd) }
    }
    primary.extend(secondary);
    primary
}

fn appbar(state: u32) -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.unwrap_or_default(),
        lParam: LPARAM(state as isize),
        ..Default::default()
    }
}

pub fn appbar_state() -> u32 {
    let mut data = appbar(0);
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) as u32 }
}

pub fn set_appbar_state(state: u32) {
    let mut data = appbar(state);
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
}

/// (monitor, área útil) de cada monitor, em pixels físicos.
pub fn monitors() -> Vec<(Rect, Rect)> {
    unsafe extern "system" fn each(mon: HMONITOR, _dc: HDC, _r: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<(Rect, Rect)>) };
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(mon, &mut info) }.as_bool() {
            out.push((rect(info.rcMonitor), rect(info.rcWork)));
        }
        BOOL(1)
    }
    let mut out: Vec<(Rect, Rect)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

pub fn set_work_area(r: Rect, broadcast: bool) -> bool {
    let mut value = RECT { left: r.0, top: r.1, right: r.2, bottom: r.3 };
    let flags = if broadcast { SPIF_SENDCHANGE } else { SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0) };
    unsafe { SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut value as *mut _ as *mut _), flags) }.is_ok()
}

/// Área útil com `reserve` px livres embaixo (onde fica a Doca).
pub fn work_rect(monitor: Rect, reserve: i32) -> Rect {
    let (left, top, right, bottom) = monitor;
    (left, top, right, (bottom - reserve.max(0)).max(top + 1))
}

/// Esconde e restaura a barra do Windows (com marcador em disco para restaurar depois de uma queda).
pub struct TaskbarHider {
    marker: PathBuf,
    pub hidden: bool,
    pub peeking: bool,
    saved: Vec<(Rect, Rect)>,
    bars: Vec<isize>,
    ticks: u32,
    saved_state: Option<u32>,
    autohide_changed: bool,
    autohide_active: bool,
    custom_work: Vec<Rect>,
}

fn rect_json(r: Rect) -> String {
    format!("[{},{},{},{}]", r.0, r.1, r.2, r.3)
}

fn parse_rect(v: &serde_like::Value) -> Option<Rect> {
    let a = v.as_array()?;
    Some((a.first()?.as_i64()? as i32, a.get(1)?.as_i64()? as i32, a.get(2)?.as_i64()? as i32, a.get(3)?.as_i64()? as i32))
}

/// Mínimo de JSON para o marcador (sem trazer o serde para este crate).
mod serde_like {
    #[derive(Debug, Clone, PartialEq)]
    pub enum Value {
        Num(f64),
        Bool(bool),
        Null,
        Arr(Vec<Value>),
        Obj(Vec<(String, Value)>),
    }

    impl Value {
        pub fn as_array(&self) -> Option<&Vec<Value>> {
            if let Value::Arr(a) = self { Some(a) } else { None }
        }
        pub fn as_i64(&self) -> Option<i64> {
            if let Value::Num(n) = self { Some(*n as i64) } else { None }
        }
        pub fn get(&self, key: &str) -> Option<&Value> {
            if let Value::Obj(o) = self { o.iter().find(|(k, _)| k == key).map(|(_, v)| v) } else { None }
        }
    }

    pub fn parse(text: &str) -> Option<Value> {
        let mut chars = text.chars().filter(|c| !c.is_whitespace()).peekable();
        let v = value(&mut chars)?;
        Some(v)
    }

    fn value(it: &mut std::iter::Peekable<impl Iterator<Item = char>>) -> Option<Value> {
        match *it.peek()? {
            '[' => {
                it.next();
                let mut out = Vec::new();
                if it.peek() == Some(&']') {
                    it.next();
                    return Some(Value::Arr(out));
                }
                loop {
                    out.push(value(it)?);
                    match it.next()? {
                        ',' => continue,
                        ']' => return Some(Value::Arr(out)),
                        _ => return None,
                    }
                }
            }
            '{' => {
                it.next();
                let mut out = Vec::new();
                if it.peek() == Some(&'}') {
                    it.next();
                    return Some(Value::Obj(out));
                }
                loop {
                    if it.next()? != '"' {
                        return None;
                    }
                    let key: String = it.by_ref().take_while(|c| *c != '"').collect();
                    if it.next()? != ':' {
                        return None;
                    }
                    out.push((key, value(it)?));
                    match it.next()? {
                        ',' => continue,
                        '}' => return Some(Value::Obj(out)),
                        _ => return None,
                    }
                }
            }
            't' => {
                for _ in 0..4 {
                    it.next();
                }
                Some(Value::Bool(true))
            }
            'f' => {
                for _ in 0..5 {
                    it.next();
                }
                Some(Value::Bool(false))
            }
            'n' => {
                for _ in 0..4 {
                    it.next();
                }
                Some(Value::Null)
            }
            _ => {
                let mut num = String::new();
                while let Some(c) = it.peek() {
                    if c.is_ascii_digit() || matches!(c, '-' | '.' | 'e' | 'E' | '+') {
                        num.push(*c);
                        it.next();
                    } else {
                        break;
                    }
                }
                num.parse().ok().map(Value::Num)
            }
        }
    }
}

impl TaskbarHider {
    pub fn new(marker: PathBuf) -> Self {
        Self {
            marker,
            hidden: false,
            peeking: false,
            saved: Vec::new(),
            bars: Vec::new(),
            ticks: 0,
            saved_state: None,
            autohide_changed: false,
            autohide_active: false,
            custom_work: Vec::new(),
        }
    }

    /// Esconde as barras do Windows; `reserve(monitor)` diz quantos pixels deixar livres embaixo.
    pub fn hide(&mut self, reserve: &dyn Fn(Rect) -> i32) -> bool {
        let bars = taskbar_windows();
        if bars.is_empty() {
            return false;
        }
        self.bars = bars.clone();
        self.ticks = 0;
        if !self.hidden {
            self.saved = monitors().into_iter().filter(|(m, w)| m != w).collect();
            let orig = appbar_state();
            self.saved_state = Some(orig);
            self.autohide_changed = false;
            self.autohide_active = orig & ABS_AUTOHIDE != 0;
            if orig & ABS_AUTOHIDE == 0 {
                set_appbar_state(orig | ABS_AUTOHIDE);
                self.autohide_changed = true;
                self.autohide_active = true;
            }
            let areas: Vec<String> = self.saved.iter().map(|(m, w)| format!("[{},{}]", rect_json(*m), rect_json(*w))).collect();
            let payload = format!(
                "{{\"version\": 2, \"appbar_state\": {orig}, \"autohide_changed\": {}, \"work_areas\": [{}]}}",
                self.autohide_changed,
                areas.join(", ")
            );
            if let Err(e) = std::fs::write(&self.marker, payload) {
                log::warn!("marcador da barra escondida: {e}");
            }
        }
        for hwnd in &bars {
            unsafe {
                let _ = ShowWindowAsync(h(*hwnd), SW_HIDE);
            }
        }
        self.peeking = false;
        self.hidden = true;
        self.apply_work_areas(reserve);
        true
    }

    /// Área útil de cada monitor = tela menos a Doca (ou a tela toda).
    pub fn apply_work_areas(&mut self, reserve: &dyn Fn(Rect) -> i32) {
        for (mon, work) in monitors() {
            let res = reserve(mon);
            let wanted = work_rect(mon, res);
            if self.autohide_active {
                if res > 0 {
                    if work != wanted {
                        set_work_area(wanted, false);
                    }
                    if !self.custom_work.contains(&mon) {
                        self.custom_work.push(mon);
                    }
                } else if let Some(i) = self.custom_work.iter().position(|m| *m == mon) {
                    if work != wanted {
                        set_work_area(wanted, false);
                    }
                    self.custom_work.remove(i);
                }
            } else if work != wanted {
                set_work_area(wanted, false);
            }
        }
    }

    /// Mostra a barra do Windows por um tempo (ex.: para usar a bandeja) e esconde de novo.
    pub fn peek(&mut self, on: bool) {
        if !self.hidden {
            return;
        }
        self.peeking = on;
        self.bars = taskbar_windows();
        for hwnd in &self.bars {
            unsafe {
                let _ = ShowWindowAsync(h(*hwnd), if on { SW_SHOW } else { SW_HIDE });
            }
        }
    }

    /// O Explorer às vezes mostra a barra de novo (ao reiniciar, por exemplo): esconde outra vez.
    pub fn reassert(&mut self, refresh: bool) {
        if !self.hidden || self.peeking {
            return;
        }
        self.ticks += 1;
        if refresh || self.bars.is_empty() || self.ticks >= 20 || self.bars.iter().any(|b| !is_window(*b)) {
            self.bars = taskbar_windows();
            self.ticks = 0;
        }
        for hwnd in &self.bars {
            unsafe {
                if IsWindowVisible(h(*hwnd)).as_bool() {
                    let _ = ShowWindowAsync(h(*hwnd), SW_HIDE);
                }
            }
        }
    }

    pub fn restore(&mut self) {
        let mut saved = std::mem::take(&mut self.saved);
        let mut saved_state = self.saved_state.take();
        let mut autohide_changed = self.autohide_changed;
        let custom = !self.custom_work.is_empty();
        if saved.is_empty()
            && !autohide_changed
            && let Some(raw) = std::fs::read_to_string(&self.marker).ok().and_then(|t| serde_like::parse(&t))
        {
            saved = raw
                .get("work_areas")
                .and_then(|a| a.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|pair| {
                            let p = pair.as_array()?;
                            Some((parse_rect(p.first()?)?, parse_rect(p.get(1)?)?))
                        })
                        .collect()
                })
                .unwrap_or_default();
            saved_state = raw.get("appbar_state").and_then(|v| v.as_i64()).map(|v| v as u32);
            autohide_changed = matches!(raw.get("autohide_changed"), Some(serde_like::Value::Bool(true)));
        }
        let bars = taskbar_windows();
        if autohide_changed && let Some(state) = saved_state {
            set_appbar_state(state);
        }
        for hwnd in &bars {
            unsafe {
                let _ = ShowWindow(h(*hwnd), SW_SHOW);
            }
        }
        if !autohide_changed || custom {
            let current: Vec<Rect> = monitors().into_iter().map(|(m, _)| m).collect();
            for (mon, work) in saved {
                if current.contains(&mon) {
                    set_work_area(work, false);
                }
            }
        }
        let _ = std::fs::remove_file(&self.marker);
        self.bars.clear();
        self.ticks = 0;
        self.autohide_changed = false;
        self.autohide_active = false;
        self.custom_work.clear();
        self.hidden = false;
        self.peeking = false;
    }

    /// Na abertura: se um Ventude anterior deixou a barra escondida, mostra de volta.
    pub fn recover(&mut self) -> bool {
        if self.marker.exists() {
            self.restore();
            return true;
        }
        false
    }
}

/// Posição do cursor na tela (pixels físicos).
pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_tab_rules() {
        assert!(is_app_window(true, "Bloco de notas", 0, 0, false, "Notepad", 10, 1));
        assert!(!is_app_window(true, "", 0, 0, false, "Notepad", 10, 1));
        assert!(!is_app_window(true, "x", 5, 0, false, "Notepad", 10, 1));
        assert!(!is_app_window(true, "x", 0, WS_EX_TOOLWINDOW.0, false, "Notepad", 10, 1));
        assert!(is_app_window(true, "x", 0, WS_EX_TOOLWINDOW.0 | WS_EX_APPWINDOW.0, false, "Notepad", 10, 1));
        assert!(!is_app_window(true, "x", 0, 0, true, "Notepad", 10, 1));
        assert!(!is_app_window(true, "x", 0, 0, false, "Progman", 10, 1));
        assert!(!is_app_window(true, "x", 0, 0, false, "Notepad", 1, 1));
    }

    #[test]
    fn work_area_math() {
        assert_eq!(work_rect((0, 0, 1920, 1080), 64), (0, 0, 1920, 1016));
        assert_eq!(work_rect((0, 0, 1920, 1080), 0), (0, 0, 1920, 1080));
    }

    #[test]
    fn marker_json() {
        let text = r#"{"version": 2, "appbar_state": 2, "autohide_changed": true, "work_areas": [[[0,0,1920,1080],[0,0,1920,1032]]]}"#;
        let v = serde_like::parse(text).unwrap();
        assert_eq!(v.get("appbar_state").and_then(|v| v.as_i64()), Some(2));
        let pair = &v.get("work_areas").unwrap().as_array().unwrap()[0];
        let p = pair.as_array().unwrap();
        assert_eq!(parse_rect(&p[1]), Some((0, 0, 1920, 1032)));
    }

    #[test]
    fn lists_without_crashing() {
        let _com = crate::com::ComApartment::sta();
        let _ = list_windows(std::process::id());
        let _ = taskbar_windows();
        assert!(!monitors().is_empty());
    }
}
