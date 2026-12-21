//! Superfícies do Ventude (ilha, Doca, avisos, cortina...): janelas sem moldura, transparentes por
//! pixel, sempre por cima e que não roubam o foco de quem está digitando.
//!
//! É uma plataforma própria do Slint: cada componente criado vira uma janela em camadas
//! (`WS_EX_LAYERED`) desenhada pelo renderizador de software direto num bitmap BGRA, que vai para
//! a tela com `UpdateLayeredWindowIndirect` (só o pedaço que mudou). Pixel 100% transparente deixa
//! o mouse passar para o que está atrás, então a janela pode ser maior que o desenho.
//!
//! Superfícies que pedem teclado (Lançador, Ajustes, menus) viram ativáveis com `set_activatable`
//! e recebem o foco com `activate`; as outras nunca tiram o foco de ninguém.

#![cfg(windows)]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{PremultipliedRgbaColor, RepaintBufferType, SoftwareRenderer, TargetPixel};
use slint::platform::{Clipboard, EventLoopProxy, Key, Platform, PointerEventButton, Renderer, WindowAdapter, WindowEvent};
use slint::{EventLoopError, LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize, PlatformError, SharedString, WindowPosition, WindowSize};
use windows::Win32::Foundation::{COLORREF, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, ScreenToClient, SelectObject, BitBlt, SRCCOPY, GetDC, ReleaseDC, PAINTSTRUCT, BeginPaint, EndPaint,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Threading::{GetCurrentThreadId, INFINITE};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

/// Avisado quando a janela ganha ou perde o foco.
type ActiveHook = Rc<dyn Fn(bool)>;

const WM_WAKE: u32 = WM_APP + 0x51;
/// `WM_MOUSELEAVE` (fica em Win32_UI_Controls, que não usamos para mais nada).
const WM_MOUSELEAVE: u32 = 0x02A3;
const FRAME: Duration = Duration::from_millis(16);

// ------------------------------------------------------------------ pixel

/// Pixel do bitmap da janela em camadas: BGRA com alfa pré-multiplicado.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Bgra {
    pub b: u8,
    pub g: u8,
    pub r: u8,
    pub a: u8,
}

impl TargetPixel for Bgra {
    fn blend(&mut self, c: PremultipliedRgbaColor) {
        let keep = (u8::MAX - c.alpha) as u16;
        self.r = (self.r as u16 * keep / 255) as u8 + c.red;
        self.g = (self.g as u16 * keep / 255) as u8 + c.green;
        self.b = (self.b as u16 * keep / 255) as u8 + c.blue;
        self.a = (self.a as u16 * keep / 255) as u8 + c.alpha;
    }

    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { b, g, r, a: 255 }
    }

    /// Fundo transparente: onde o Slint não desenha, o clique atravessa.
    fn background() -> Self {
        Self::default()
    }
}

// ------------------------------------------------------------------ monitores

/// Monitor em pixels físicos.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub rect: (i32, i32, i32, i32),
    /// Área útil (sem a barra de tarefas).
    pub work: (i32, i32, i32, i32),
    pub scale: f32,
    pub primary: bool,
}

/// Monitores com o principal primeiro (como a ordem de `monitor_index` do Python).
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        if let Some(m) = monitor_info(monitor) {
            list.push(m);
        }
        BOOL(1)
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|m| (!m.primary, m.rect.0, m.rect.1));
    list
}

fn monitor_info(monitor: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let r = |r: RECT| (r.left, r.top, r.right - r.left, r.bottom - r.top);
    Some(Monitor { rect: r(info.rcMonitor), work: r(info.rcWork), scale: monitor_scale(monitor), primary: info.dwFlags & MONITORINFOF_PRIMARY != 0 })
}

fn monitor_scale(monitor: HMONITOR) -> f32 {
    let (mut x, mut y) = (96u32, 96u32);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_err() {
        return 1.0;
    }
    x.max(48) as f32 / 96.0
}

/// Escala (DPI / 96) do monitor que contém o ponto.
pub fn scale_at(x: i32, y: i32) -> f32 {
    monitor_scale(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

// ------------------------------------------------------------------ bitmap

struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut Bgra,
    width: usize,
    height: usize,
}

impl Dib {
    fn new(width: usize, height: usize) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // de cima para baixo
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap.into());
            Some(Self { dc, bitmap, old, bits: bits.cast(), width, height })
        }
    }

    fn pixels(&mut self) -> &mut [Bgra] {
        // O DIB tem width*height pixels de 4 bytes, alinhados (32 bits por pixel não tem sobra).
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.width * self.height) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

// ------------------------------------------------------------------ superfície

/// Uma janela em camadas ligada a um componente do Slint.
pub struct Surface {
    window: slint::Window,
    renderer: SoftwareRenderer,
    hwnd: Cell<isize>,
    size: Cell<PhysicalSize>,
    logical: Cell<Option<LogicalSize>>,
    position: Cell<PhysicalPosition>,
    visible: Cell<bool>,
    shown: Cell<bool>,
    needs_redraw: Cell<bool>,
    dib: RefCell<Option<Dib>>,
    tracking: Cell<bool>,
    buttons: Cell<u8>,
    activatable: Cell<bool>,
    active: Cell<bool>,
    on_active: RefCell<Option<ActiveHook>>,
    /// Metade alta de um caractere fora do BMP (emoji) que chegou em dois `WM_CHAR`.
    surrogate: Cell<u16>,
    /// Janela comum (sem camadas), pintada por BitBlt: o DWM só desenha miniaturas ao vivo
    /// (prévias da Doca) dentro de janelas assim.
    opaque: Cell<bool>,
}

thread_local! {
    static SURFACES: RefCell<Vec<Weak<Surface>>> = const { RefCell::new(Vec::new()) };
    static DISPLAY_HOOK: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

fn live() -> Vec<Rc<Surface>> {
    SURFACES.with(|s| {
        let mut list = s.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        list.iter().filter_map(Weak::upgrade).collect()
    })
}

fn by_hwnd(hwnd: HWND) -> Option<Rc<Surface>> {
    live().into_iter().find(|s| s.hwnd.get() == hwnd.0 as isize)
}

fn by_window(window: &slint::Window) -> Option<Rc<Surface>> {
    live().into_iter().find(|s| std::ptr::eq(&s.window, window))
}

impl Surface {
    fn new() -> Result<Rc<Self>, PlatformError> {
        let surface = Rc::new_cyclic(|weak: &Weak<Self>| {
            let adapter: Weak<dyn WindowAdapter> = weak.clone();
            Self {
                window: slint::Window::new(adapter),
                renderer: SoftwareRenderer::new_with_repaint_buffer_type(RepaintBufferType::ReusedBuffer),
                hwnd: Cell::new(0),
                size: Cell::new(PhysicalSize::default()),
                logical: Cell::new(None),
                position: Cell::new(PhysicalPosition::default()),
                visible: Cell::new(false),
                shown: Cell::new(false),
                needs_redraw: Cell::new(true),
                dib: RefCell::new(None),
                tracking: Cell::new(false),
                buttons: Cell::new(0),
                activatable: Cell::new(false),
                active: Cell::new(false),
                on_active: RefCell::new(None),
                surrogate: Cell::new(0),
                opaque: Cell::new(false),
            }
        });
        let hwnd = create_hwnd().map_err(|e| PlatformError::Other(format!("janela da superfície: {e}")))?;
        surface.hwnd.set(hwnd.0 as isize);
        SURFACES.with(|s| s.borrow_mut().push(Rc::downgrade(&surface)));
        Ok(surface)
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd.get() as *mut _)
    }

    fn scale(&self) -> f32 {
        self.window.scale_factor()
    }

    fn set_scale(&self, scale: f32) {
        if (scale - self.scale()).abs() > f32::EPSILON {
            self.window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
            if let Some(logical) = self.logical.get() {
                self.apply_size(logical);
            }
        }
    }

    fn apply_size(&self, logical: LogicalSize) {
        let scale = self.scale();
        let physical = PhysicalSize::new((logical.width * scale).round().max(1.0) as u32, (logical.height * scale).round().max(1.0) as u32);
        self.logical.set(Some(logical));
        if physical != self.size.get() {
            self.size.set(physical);
            let p = self.position.get();
            unsafe {
                let _ = SetWindowPos(self.hwnd(), None, p.x, p.y, physical.width as i32, physical.height as i32, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        self.window.dispatch_event(WindowEvent::Resized { size: logical });
        self.needs_redraw.set(true);
    }

    fn logical_point(&self, x: i32, y: i32) -> LogicalPosition {
        let scale = self.scale();
        LogicalPosition::new(x as f32 / scale, y as f32 / scale)
    }

    /// Desenha o que mudou e manda para a tela.
    fn draw_if_needed(&self) {
        if !self.needs_redraw.replace(false) {
            return;
        }
        let size = self.size.get();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let mut slot = self.dib.borrow_mut();
        let fresh = slot.as_ref().is_none_or(|d| d.width != size.width as usize || d.height != size.height as usize);
        if fresh {
            *slot = Dib::new(size.width as usize, size.height as usize);
        }
        let Some(dib) = slot.as_mut() else { return };
        let width = dib.width;
        let region = if fresh {
            // Bitmap novo: desenha tudo uma vez.
            self.renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            let region = self.renderer.render(dib.pixels(), width);
            self.renderer.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
            region
        } else {
            self.renderer.render(dib.pixels(), width)
        };
        let origin = region.bounding_box_origin();
        let extent = region.bounding_box_size();
        let dirty = RECT { left: origin.x, top: origin.y, right: origin.x + extent.width as i32, bottom: origin.y + extent.height as i32 };
        if !fresh && (extent.width == 0 || extent.height == 0) {
            return;
        }
        if self.opaque.get() {
            unsafe {
                let dc = GetDC(Some(self.hwnd()));
                let (x, y, w, h) = if fresh { (0, 0, size.width as i32, size.height as i32) } else { (dirty.left, dirty.top, dirty.right - dirty.left, dirty.bottom - dirty.top) };
                let _ = BitBlt(dc, x, y, w, h, Some(dib.dc), x, y, SRCCOPY);
                ReleaseDC(Some(self.hwnd()), dc);
            }
            drop(slot);
            if self.visible.get() && !self.shown.get() {
                self.shown.set(true);
                unsafe {
                    let _ = ShowWindow(self.hwnd(), SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(self.hwnd(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
            return;
        }
        let position = self.position.get();
        let dst = POINT { x: position.x, y: position.y };
        let src = POINT::default();
        let psize = SIZE { cx: size.width as i32, cy: size.height as i32 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &dst,
            psize: &psize,
            hdcSrc: dib.dc,
            pptSrc: &src,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: if fresh { std::ptr::null() } else { &dirty },
        };
        unsafe {
            if !UpdateLayeredWindowIndirect(self.hwnd(), &info).as_bool() {
                log::warn!("UpdateLayeredWindowIndirect falhou");
            }
        }
        drop(slot);
        if self.visible.get() && !self.shown.get() {
            self.shown.set(true);
            unsafe {
                let _ = ShowWindow(self.hwnd(), SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
}

impl WindowAdapter for Surface {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn set_size(&self, size: WindowSize) {
        self.apply_size(size.to_logical(self.scale()));
    }

    fn position(&self) -> Option<PhysicalPosition> {
        Some(self.position.get())
    }

    fn set_position(&self, position: WindowPosition) {
        let p = position.to_physical(self.scale());
        self.position.set(p);
        let size = self.size.get();
        unsafe {
            let _ = SetWindowPos(self.hwnd(), None, p.x, p.y, size.width as i32, size.height as i32, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE);
        }
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        self.visible.set(visible);
        if visible {
            self.needs_redraw.set(true);
        } else {
            self.shown.set(false);
            unsafe {
                let _ = ShowWindow(self.hwnd(), SW_HIDE);
            }
        }
        Ok(())
    }

    fn request_redraw(&self) {
        self.needs_redraw.set(true);
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd());
        }
    }
}

// ------------------------------------------------------------------ API para os apps

/// Põe a janela do componente em `(x, y)` (pixels físicos da tela) com `width` × `height`
/// lógicos, na escala do monitor desse ponto.
pub fn place(window: &slint::Window, x: i32, y: i32, width: f32, height: f32) {
    let Some(surface) = by_window(window) else { return };
    surface.position.set(PhysicalPosition::new(x, y));
    surface.set_scale(scale_at(x + 1, y + 1));
    surface.apply_size(LogicalSize::new(width, height));
    let size = surface.size.get();
    unsafe {
        let _ = SetWindowPos(surface.hwnd(), None, x, y, size.width as i32, size.height as i32, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Canto da janela na tela (pixels físicos) e a escala dela.
pub fn window_origin(window: &slint::Window) -> Option<(i32, i32, f32)> {
    let surface = by_window(window)?;
    let p = surface.position.get();
    Some((p.x, p.y, surface.scale()))
}

/// HWND da janela do componente (0 se não for uma superfície).
pub fn hwnd_of(window: &slint::Window) -> isize {
    by_window(window).map(|s| s.hwnd.get()).unwrap_or(0)
}

/// Janela opaca (sem camadas): o fundo todo é desenhado e o DWM pode pôr miniaturas ao vivo
/// dentro dela. Chamar antes de mostrar.
pub fn set_opaque(window: &slint::Window, on: bool) {
    let Some(surface) = by_window(window) else { return };
    surface.opaque.set(on);
    unsafe {
        let ex = GetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE);
        let ex = if on { ex & !(WS_EX_LAYERED.0 as isize) } else { ex | WS_EX_LAYERED.0 as isize };
        SetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE, ex);
    }
    surface.dib.borrow_mut().take();
    surface.needs_redraw.set(true);
}

/// Cliques e o mouse passam direto pela janela (para o que estiver embaixo).
pub fn set_click_through(window: &slint::Window, on: bool) {
    let Some(surface) = by_window(window) else { return };
    unsafe {
        let ex = GetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE);
        let ex = if on { ex | WS_EX_TRANSPARENT.0 as isize } else { ex & !(WS_EX_TRANSPARENT.0 as isize) };
        SetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE, ex);
    }
}

/// Deixa a superfície receber foco e teclado (ou volta a nunca roubar o foco).
pub fn set_activatable(window: &slint::Window, on: bool) {
    let Some(surface) = by_window(window) else { return };
    surface.activatable.set(on);
    unsafe {
        let ex = GetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE);
        let ex = if on { ex & !(WS_EX_NOACTIVATE.0 as isize) } else { ex | WS_EX_NOACTIVATE.0 as isize };
        SetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE, ex);
    }
}

/// Traz a superfície para a frente com o foco do teclado. O Windows só deixa quem recebeu a
/// última entrada (atalho, clique na bandeja) trocar a janela da frente; se recusar, um Alt
/// solto antes destrava (o truque usado por lançadores).
pub fn activate(window: &slint::Window) {
    let Some(surface) = by_window(window) else { return };
    if !surface.activatable.get() {
        set_activatable(window, true);
    }
    let hwnd = surface.hwnd();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        if !SetForegroundWindow(hwnd).as_bool() {
            let alt = |flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, dwFlags: flags, ..Default::default() } },
            };
            SendInput(&[alt(KEYBD_EVENT_FLAGS(0)), alt(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
        }
        let _ = SetFocus(Some(hwnd));
    }
}

/// Põe a superfície acima das outras janelas "sempre no topo" (sem roubar o foco).
pub fn raise(window: &slint::Window) {
    let Some(surface) = by_window(window) else { return };
    unsafe {
        let _ = SetWindowPos(surface.hwnd(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// A superfície tem o foco agora?
pub fn is_active(window: &slint::Window) -> bool {
    by_window(window).is_some_and(|s| s.active.get())
}

/// Avisa quando a superfície ganha ou perde o foco (menus e o Lançador fecham ao perder).
pub fn on_active_changed(window: &slint::Window, hook: impl Fn(bool) + 'static) {
    if let Some(surface) = by_window(window) {
        *surface.on_active.borrow_mut() = Some(Rc::new(hook));
    }
}

/// Chamado quando monitores, escala ou área útil mudam (para reposicionar as superfícies).
pub fn on_display_change(hook: impl Fn() + 'static) {
    DISPLAY_HOOK.with(|h| *h.borrow_mut() = Some(Rc::new(hook)));
}

/// Liga a consciência de DPI por monitor e instala a plataforma. Chamar antes de criar
/// qualquer componente.
pub fn init() -> Result<(), PlatformError> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let thread = unsafe { GetCurrentThreadId() };
    MAIN_THREAD.store(thread, Ordering::Relaxed);
    slint::platform::set_platform(Box::new(SurfacePlatform { start: Instant::now(), queue: Arc::new(Queue::default()) }))
        .map_err(|e| PlatformError::Other(format!("plataforma do Slint: {e}")))
}

// ------------------------------------------------------------------ janela Win32

fn create_hwnd() -> windows::core::Result<HWND> {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("VentudeSurface");
        if !REGISTERED.swap(true, Ordering::Relaxed) {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!("Ventude"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

fn point(lparam: LPARAM) -> (i32, i32) {
    ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn button_of(msg: u32) -> Option<(PointerEventButton, bool, u8)> {
    Some(match msg {
        WM_LBUTTONDOWN => (PointerEventButton::Left, true, 1),
        WM_LBUTTONUP => (PointerEventButton::Left, false, 1),
        WM_RBUTTONDOWN => (PointerEventButton::Right, true, 2),
        WM_RBUTTONUP => (PointerEventButton::Right, false, 2),
        WM_MBUTTONDOWN => (PointerEventButton::Middle, true, 4),
        WM_MBUTTONUP => (PointerEventButton::Middle, false, 4),
        _ => return None,
    })
}

fn held(key: VIRTUAL_KEY) -> bool {
    let state = unsafe { GetKeyState(key.0 as i32) };
    state < 0
}

/// Texto do Slint para uma tecla especial, ou a letra/número com Ctrl (atalhos como Ctrl+A).
/// O resto chega pelo `WM_CHAR` (já com acento, Shift e AltGr resolvidos pelo Windows).
fn key_text(vk: VIRTUAL_KEY) -> Option<SharedString> {
    let key = match vk {
        VK_BACK => Key::Backspace,
        VK_TAB if held(VK_SHIFT) => Key::Backtab,
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Return,
        VK_ESCAPE => Key::Escape,
        VK_DELETE => Key::Delete,
        VK_INSERT => Key::Insert,
        VK_LEFT => Key::LeftArrow,
        VK_RIGHT => Key::RightArrow,
        VK_UP => Key::UpArrow,
        VK_DOWN => Key::DownArrow,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => Key::Shift,
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => Key::Control,
        VK_MENU | VK_LMENU | VK_RMENU => Key::Alt,
        VK_LWIN | VK_RWIN => Key::Meta,
        VK_F1 => Key::F1,
        VK_F2 => Key::F2,
        VK_F3 => Key::F3,
        VK_F4 => Key::F4,
        VK_F5 => Key::F5,
        VK_F6 => Key::F6,
        VK_F7 => Key::F7,
        VK_F8 => Key::F8,
        VK_F9 => Key::F9,
        VK_F10 => Key::F10,
        VK_F11 => Key::F11,
        VK_F12 => Key::F12,
        // Ctrl+letra (sem AltGr, que é Ctrl+Alt e escreve caracteres).
        _ if held(VK_CONTROL) && !held(VK_MENU) && (0x41..=0x5A).contains(&vk.0) => {
            return Some(SharedString::from(((vk.0 as u8) as char).to_ascii_lowercase().to_string()));
        }
        _ if held(VK_CONTROL) && !held(VK_MENU) && (0x30..=0x39).contains(&vk.0) => {
            return Some(SharedString::from(((vk.0 as u8) as char).to_string()));
        }
        VK_OEM_COMMA if held(VK_CONTROL) && !held(VK_MENU) => return Some(SharedString::from(",")),
        _ => return None,
    };
    Some(key.into())
}

// ------------------------------------------------------------------ área de transferência

fn clipboard_get() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let text = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
            let global = HGLOBAL(handle.0);
            let ptr = GlobalLock(global) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let max = GlobalSize(global) / 2;
            let units = std::slice::from_raw_parts(ptr, max);
            let len = units.iter().position(|&u| u == 0).unwrap_or(max);
            let text = String::from_utf16_lossy(&units[..len]);
            let _ = GlobalUnlock(global);
            Some(text)
        })();
        let _ = CloseClipboard();
        text
    }
}

fn clipboard_set(text: &str) {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2) {
            let ptr = GlobalLock(global) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
                let _ = GlobalUnlock(global);
                // Dono passa a ser o sistema; não liberar.
                let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(global.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            let activatable = by_hwnd(hwnd).is_some_and(|s| s.activatable.get());
            return LRESULT(if activatable { MA_ACTIVATE } else { MA_NOACTIVATE } as isize);
        }
        WM_CLOSE => return LRESULT(0),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            if let Some(hook) = DISPLAY_HOOK.with(|h| h.borrow().clone()) {
                // Fora do tratamento da mensagem: o gancho pode recriar janelas.
                slint::Timer::single_shot(Duration::from_millis(50), move || hook());
            }
        }
        _ => {}
    }
    let Some(surface) = by_hwnd(hwnd) else { return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) } };
    match msg {
        WM_ERASEBKGND if surface.opaque.get() => return LRESULT(1),
        WM_PAINT if surface.opaque.get() => {
            unsafe {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                if let Ok(slot) = surface.dib.try_borrow()
                    && let Some(dib) = slot.as_ref()
                {
                    let r = paint.rcPaint;
                    let _ = BitBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(dib.dc), r.left, r.top, SRCCOPY);
                } else {
                    surface.needs_redraw.set(true);
                }
                let _ = EndPaint(hwnd, &paint);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    match msg {
        WM_MOUSEMOVE => {
            // No teste as janelas ficam fora da tela e o mouse de verdade nunca está nelas: sem o
            // aviso de saída, o "passar o mouse" simulado continua valendo.
            if !surface.tracking.replace(true) && std::env::var_os("VENTUDE_ISLAND_TEST").is_none() {
                let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut track) };
            }
            let (x, y) = point(lparam);
            surface.window.dispatch_event(WindowEvent::PointerMoved { position: surface.logical_point(x, y) });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            surface.tracking.set(false);
            if surface.buttons.get() == 0 {
                surface.window.dispatch_event(WindowEvent::PointerExited);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32 != WA_INACTIVE;
            if surface.active.replace(active) != active {
                surface.window.dispatch_event(WindowEvent::WindowActiveChanged(active));
                if !active {
                    // Modificadores presos (Alt+Tab, Win) não podem continuar valendo.
                    for key in [Key::Shift, Key::Control, Key::Alt, Key::Meta] {
                        surface.window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
                    }
                }
                if let Some(hook) = surface.on_active.borrow().clone() {
                    slint::Timer::single_shot(Duration::ZERO, move || hook(active));
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            if let Some(text) = key_text(VIRTUAL_KEY(wparam.0 as u16)) {
                let event = if down { WindowEvent::KeyPressed { text: text.clone() } } else { WindowEvent::KeyReleased { text } };
                surface.window.dispatch_event(event);
                if msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CHAR => {
            let unit = wparam.0 as u16;
            if (0xD800..0xDC00).contains(&unit) {
                surface.surrogate.set(unit);
                return LRESULT(0);
            }
            let units: Vec<u16> = match surface.surrogate.replace(0) {
                high if high != 0 && (0xDC00..0xE000).contains(&unit) => vec![high, unit],
                _ => vec![unit],
            };
            let text = String::from_utf16_lossy(&units);
            // Controles (Backspace, Enter, Tab, Ctrl+letra) já foram pelo WM_KEYDOWN.
            if text.chars().all(|c| !c.is_control()) {
                let text = SharedString::from(text);
                surface.window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                surface.window.dispatch_event(WindowEvent::KeyReleased { text });
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let mut p = POINT { x: point(lparam).0, y: point(lparam).1 };
            let _ = unsafe { ScreenToClient(hwnd, &mut p) };
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32 / WHEEL_DELTA as f32 * 60.0;
            let (delta_x, delta_y) = if msg == WM_MOUSEWHEEL { (0.0, delta) } else { (-delta, 0.0) };
            surface.window.dispatch_event(WindowEvent::PointerScrolled { position: surface.logical_point(p.x, p.y), delta_x, delta_y });
            LRESULT(0)
        }
        _ => {
            if let Some((button, down, bit)) = button_of(msg) {
                let (x, y) = point(lparam);
                let position = surface.logical_point(x, y);
                if down {
                    if surface.buttons.get() == 0 {
                        unsafe { SetCapture(hwnd) };
                    }
                    surface.buttons.set(surface.buttons.get() | bit);
                    surface.window.dispatch_event(WindowEvent::PointerPressed { position, button });
                } else {
                    surface.buttons.set(surface.buttons.get() & !bit);
                    if surface.buttons.get() == 0 {
                        let _ = unsafe { ReleaseCapture() };
                    }
                    surface.window.dispatch_event(WindowEvent::PointerReleased { position, button });
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

// ------------------------------------------------------------------ plataforma e laço

static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);
static QUIT: AtomicBool = AtomicBool::new(false);

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    jobs: Mutex<VecDeque<Job>>,
}

impl Queue {
    fn wake() {
        unsafe {
            let _ = PostThreadMessageW(MAIN_THREAD.load(Ordering::Relaxed), WM_WAKE, WPARAM(0), LPARAM(0));
        }
    }

    fn drain(&self) {
        loop {
            let job = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            match job {
                Some(job) => job(),
                None => break,
            }
        }
    }
}

struct Proxy(Arc<Queue>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        QUIT.store(true, Ordering::Relaxed);
        Queue::wake();
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        self.0.jobs.lock().unwrap_or_else(|e| e.into_inner()).push_back(event);
        Queue::wake();
        Ok(())
    }
}

struct SurfacePlatform {
    start: Instant,
    queue: Arc<Queue>,
}

impl Platform for SurfacePlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(Surface::new()? as Rc<dyn WindowAdapter>)
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.queue.clone())))
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if clipboard == Clipboard::DefaultClipboard {
            clipboard_set(text);
        }
    }

    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        if clipboard == Clipboard::DefaultClipboard { clipboard_get() } else { None }
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let mut last_frame = Instant::now();
        loop {
            slint::platform::update_timers_and_animations();
            self.queue.drain();
            if QUIT.swap(false, Ordering::Relaxed) {
                return Ok(());
            }
            let surfaces = live();
            let mut animating = false;
            for surface in &surfaces {
                surface.draw_if_needed();
                animating |= surface.window.has_active_animations();
            }
            drop(surfaces);
            let wait = if animating {
                let next = FRAME.saturating_sub(last_frame.elapsed());
                last_frame = Instant::now() + next;
                Some(next)
            } else {
                slint::platform::duration_until_next_timer_update()
            };
            let ms = wait.map(|d| d.as_millis().min(u32::MAX as u128 - 1) as u32).unwrap_or(INFINITE);
            unsafe {
                if ms > 0 {
                    MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                }
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        return Ok(());
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplied_blend() {
        let mut px = Bgra::background();
        assert_eq!(px, Bgra { b: 0, g: 0, r: 0, a: 0 });
        // 50% branco sobre transparente: continua pré-multiplicado.
        px.blend(PremultipliedRgbaColor { red: 128, green: 128, blue: 128, alpha: 128 });
        assert_eq!(px, Bgra { b: 128, g: 128, r: 128, a: 128 });
        // Opaco cobre tudo.
        px.blend(PremultipliedRgbaColor { red: 10, green: 20, blue: 30, alpha: 255 });
        assert_eq!(px, Bgra { b: 30, g: 20, r: 10, a: 255 });
        assert_eq!(Bgra::from_rgb(1, 2, 3), Bgra { b: 3, g: 2, r: 1, a: 255 });
    }

    #[test]
    fn monitors_listed() {
        let list = monitors();
        assert!(!list.is_empty());
        assert!(list[0].primary);
        assert!(list.iter().all(|m| m.scale >= 0.5 && m.rect.2 > 0));
    }
}
