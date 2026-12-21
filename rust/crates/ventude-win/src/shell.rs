//! Thread do Shell: menu de contexto do Explorer, área de transferência de arquivos e operações com
//! Lixeira e desfazer. Tudo roda numa thread STA com uma janela escondida e laço de mensagens próprio:
//! o menu (`TrackPopupMenuEx`) precisa de uma janela da mesma thread, submenus como "Enviar para" e
//! "Abrir com" chegam por mensagens (`IContextMenu3`), e o que vai para a área de transferência fica
//! vivo enquanto outros apps colam.

use std::cell::RefCell;
use std::path::Path;
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND, LPARAM, LRESULT, POINT, S_OK, WPARAM,
};
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropSource, IDropSource_Impl};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
use windows_core::{BOOL, HRESULT, implement};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, IDataObject};
use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_HDROP, OleGetClipboard};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, BHID_SFObject, BHID_SFUIObject, SHDoDragDrop, CMF_CANRENAME, CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE,
    CMIC_MASK_SHIFT_DOWN, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, FileOperation,
    IContextMenu, IContextMenu2, IContextMenu3, IFileOperation, IShellFolder, IShellItem, IShellItemArray,
    SHCreateItemFromParsingName, SHCreateShellItemArrayFromIDLists, SHParseDisplayName, FileOpenDialog, IFileOpenDialog,
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW, GetMessageW, HMENU, InsertMenuW,
    MF_BYPOSITION, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, RegisterClassW, SW_SHOWNORMAL, SetForegroundWindow,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_DRAWITEM,
    WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WM_NULL, WNDCLASSW, WS_POPUP,
};
use windows::core::{HSTRING, Interface, PCSTR, PCWSTR, PSTR, w};

use crate::com::{ComApartment, wide};

const FIRST: u32 = 1;
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
const LAST: u32 = 0x6FFF;
const WM_JOB: u32 = WM_APP + 7;

// Flags do IFileOperation (shellapi.h / shobjidl.h).
const FOF_SILENT: u32 = 0x0004;
const FOF_ALLOWUNDO: u32 = 0x0040;
const FOF_NOCONFIRMMKDIR: u32 = 0x0200;
const FOFX_ADDUNDORECORD: u32 = 0x2000_0000;
const FOFX_EARLYFAILURE: u32 = 0x0010_0000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// Item extra do Ventude no topo do menu de contexto.
#[derive(Clone, Debug)]
pub struct Extra {
    pub id: u32,
    pub label: String,
}

#[derive(Debug, Clone)]
pub enum ShellEvent {
    /// Item do Ventude escolhido no menu (id, itens do menu).
    Extra(u32, Vec<String>),
    /// "Renomear" escolhido no menu: quem mostra a lista faz a edição no lugar.
    Rename(String),
    /// Algo mudou na pasta (para recarregar logo, sem esperar o vigia).
    Changed(String),
    /// Pasta nova criada (caminho completo), para já entrar renomeando.
    Created(String),
    Failed(String),
    /// Fim de um arrasto que saiu do Ventude (efeito OLE: 0 nada, 1 copiou, 2 moveu, 4 atalho).
    DragDone(u32),
    /// Escolha de [`Shell::pick`]: (marca, caminhos escolhidos, itens). Cancelar não manda nada.
    Picked(u32, Vec<String>, Vec<String>),
}

enum Job {
    DragText { text: String, ui_thread: u32 },
    Menu { folder: String, items: Vec<String>, x: i32, y: i32, extras: Vec<Extra>, owner: isize, extended: bool },
    Verb { items: Vec<String>, verb: &'static str },
    Paste { folder: String, owner: isize },
    Rename { path: String, name: String, owner: isize },
    NewFolder { folder: String, name: String, owner: isize },
    Drag { items: Vec<String>, ui_thread: u32 },
    Pick { owner: isize, title: String, folders: bool, multi: bool, tag: u32, items: Vec<String> },
}

/// Fila para a thread do Shell. Clonável; cada pedido volta (se precisar) pelo callback.
#[derive(Clone)]
pub struct Shell {
    tx: Sender<Job>,
    hwnd: isize,
}

type Handler = Box<dyn Fn(ShellEvent)>;

thread_local! {
    static ACTIVE_MENU: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
    static QUEUE: RefCell<Option<(Receiver<Job>, Handler)>> = const { RefCell::new(None) };
    static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Roda os pedidos da fila. Chamado pela janela escondida (também dentro de laços modais, como o
/// do menu e o do arrasto, que despacham as mensagens no lugar do laço principal); um pedido que
/// chega durante outro espera ele terminar.
fn drain(host: HWND) {
    if BUSY.with(|b| b.replace(true)) {
        return;
    }
    loop {
        let job = QUEUE.with(|q| q.borrow().as_ref().and_then(|(rx, _)| rx.try_recv().ok()));
        let Some(job) = job else { break };
        QUEUE.with(|q| {
            if let Some((_, on_event)) = q.borrow().as_ref() {
                run(job, host, on_event.as_ref());
            }
        });
    }
    BUSY.with(|b| b.set(false));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_JOB {
        drain(hwnd);
        return LRESULT(0);
    }
    if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        let handled = ACTIVE_MENU.with(|m| {
            let menu = m.borrow();
            let menu = menu.as_ref()?;
            if let Ok(cm3) = menu.cast::<IContextMenu3>() {
                let mut result = LRESULT(0);
                unsafe { cm3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)) }.ok()?;
                return Some(result);
            }
            if let Ok(cm2) = menu.cast::<IContextMenu2>() {
                unsafe { cm2.HandleMenuMsg(msg, wparam, lparam) }.ok()?;
                return Some(LRESULT(0));
            }
            None
        });
        if let Some(result) = handled {
            return result;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

impl Shell {
    pub fn spawn(on_event: impl Fn(ShellEvent) + Send + 'static) -> Self {
        let (tx, rx): (Sender<Job>, Receiver<Job>) = unbounded();
        let (hwnd_tx, hwnd_rx) = crossbeam_channel::bounded(1);
        thread::Builder::new()
            .name("ventude-shell".into())
            .spawn(move || {
                let _ole = ComApartment::ole();
                let hwnd = unsafe { create_window() };
                QUEUE.with(|q| *q.borrow_mut() = Some((rx, Box::new(on_event))));
                let _ = hwnd_tx.send(hwnd.0 as isize);
                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            })
            .expect("thread do Shell");
        let hwnd = hwnd_rx.recv().unwrap_or(0);
        Self { tx, hwnd }
    }

    fn send(&self, job: Job) {
        if self.tx.send(job).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_JOB, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Menu de contexto do Explorer na posição de tela (x, y). Sem itens: o menu do fundo da pasta
    /// ("Novo", "Colar", "Exibir"...). `extended`: com Shift, os verbos estendidos.
    pub fn context_menu(&self, folder: &str, items: Vec<String>, (x, y): (i32, i32), extras: Vec<Extra>, owner: isize, extended: bool) {
        self.send(Job::Menu { folder: folder.into(), items, x, y, extras, owner, extended });
    }

    pub fn copy(&self, items: Vec<String>) {
        self.send(Job::Verb { items, verb: "copy" });
    }

    pub fn cut(&self, items: Vec<String>) {
        self.send(Job::Verb { items, verb: "cut" });
    }

    pub fn paste(&self, folder: &str, owner: isize) {
        self.send(Job::Paste { folder: folder.into(), owner });
    }

    pub fn rename(&self, path: &str, name: &str, owner: isize) {
        self.send(Job::Rename { path: path.into(), name: name.into(), owner });
    }

    pub fn new_folder(&self, folder: &str, name: &str, owner: isize) {
        self.send(Job::NewFolder { folder: folder.into(), name: name.into(), owner });
    }

    /// Verbo do Shell nos itens, sem menu: "properties", "openas", "runas", "copy", "cut"...
    pub fn verb(&self, items: Vec<String>, verb: &'static str) {
        self.send(Job::Verb { items, verb });
    }

    /// Começa a arrastar os arquivos para fora (Explorer, área de trabalho, e-mail, outro app ou a
    /// própria janela). Chame com o botão ainda apertado; `ui_thread` é a thread da janela de onde
    /// o arrasto saiu (`GetCurrentThreadId` nela). O fim chega como [`ShellEvent::DragDone`].
    pub fn drag(&self, items: Vec<String>, ui_thread: u32) {
        self.send(Job::Drag { items, ui_thread });
    }

    /// Janela "Abrir" do Windows para escolher arquivos (ou uma pasta). Volta como
    /// [`ShellEvent::Picked`].
    /// Arrasta um texto para fora (link, cor ou texto da Estante). Fim como [`ShellEvent::DragDone`].
    pub fn drag_text(&self, text: String, ui_thread: u32) {
        self.send(Job::DragText { text, ui_thread });
    }

    pub fn pick(&self, owner: isize, title: &str, folders: bool, multi: bool, tag: u32, items: Vec<String>) {
        self.send(Job::Pick { owner, title: title.into(), folders, multi, tag, items });
    }
}

/// Thread atual, para [`Shell::drag`].
pub fn current_thread() -> u32 {
    unsafe { GetCurrentThreadId() }
}

#[implement(IDropSource)]
struct Source {
    button: i32,
}

// O objeto vive e é chamado só na thread do Shell (STA).
unsafe impl Send for Source {}
unsafe impl Sync for Source {}

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, _keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        // Estado físico do botão: a thread do arrasto não é a da janela onde ele foi apertado.
        if unsafe { GetAsyncKeyState(self.button) } as u16 & 0x8000 == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

unsafe fn drag(items: &[String], ui_thread: u32, host: HWND) -> Result<u32, String> {
    if items.is_empty() {
        return Ok(0);
    }
    unsafe {
        let me = GetCurrentThreadId();
        // Compartilha o estado de entrada com a janela: o arrasto do OLE precisa capturar o mouse
        // que foi apertado nela.
        let attached = ui_thread != 0 && AttachThreadInput(me, ui_thread, true).as_bool();
        let result = (|| {
            let array = item_array(items)?;
            let data: IDataObject = array.BindToHandler(None, &BHID_DataObject).map_err(err)?;
            let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
            let source: IDropSource = Source { button: button.0 as i32 }.into();
            SHDoDragDrop(Some(host), &data, &source, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)
                .map(|e| e.0)
                .map_err(err)
        })();
        if attached {
            let _ = AttachThreadInput(me, ui_thread, false);
        }
        result
    }
}

unsafe fn drag_text(text: &str, ui_thread: u32, host: HWND) -> Result<u32, String> {
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    use windows::Win32::UI::Shell::SHCreateDataObject;
    if text.is_empty() {
        return Ok(0);
    }
    unsafe {
        let me = GetCurrentThreadId();
        let attached = ui_thread != 0 && AttachThreadInput(me, ui_thread, true).as_bool();
        let result = (|| {
            let data: IDataObject = SHCreateDataObject(None, None, None).map_err(err)?;
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let global = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).map_err(err)?;
            let ptr = GlobalLock(global) as *mut u16;
            if ptr.is_null() {
                return Err("sem memória".to_string());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(global);
            let format = FORMATETC { cfFormat: CF_UNICODETEXT.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
            let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: global }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
            data.SetData(&format, &medium, true).map_err(err)?;
            let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
            let source: IDropSource = Source { button: button.0 as i32 }.into();
            SHDoDragDrop(Some(host), &data, &source, DROPEFFECT_COPY).map(|e| e.0).map_err(err)
        })();
        if attached {
            let _ = AttachThreadInput(me, ui_thread, false);
        }
        result
    }
}

unsafe fn create_window() -> HWND {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("VentudeShellHost"),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("VentudeShellHost"),
            w!("Ventude Shell"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap_or_default()
    }
}

fn run(job: Job, host: HWND, on_event: &dyn Fn(ShellEvent)) {
    let result = unsafe {
        match job {
            Job::Menu { folder, items, x, y, extras, owner, extended } => {
                show_menu(&folder, &items, x, y, &extras, host, HWND(owner as *mut _), extended, on_event)
            }
            Job::Verb { items, verb } => invoke_verb(&items, verb, host),
            Job::Paste { folder, owner } => paste(&folder, HWND(owner as *mut _)).map(|_| on_event(ShellEvent::Changed(folder))),
            Job::Rename { path, name, owner } => rename(&path, &name, HWND(owner as *mut _)).map(|_| {
                if let Some(parent) = Path::new(&path).parent() {
                    on_event(ShellEvent::Changed(parent.to_string_lossy().into_owned()));
                }
            }),
            Job::NewFolder { folder, name, owner } => {
                new_folder(&folder, &name, HWND(owner as *mut _)).map(|full| on_event(ShellEvent::Created(full)))
            }
            Job::DragText { text, ui_thread } => {
                let effect = drag_text(&text, ui_thread, host);
                on_event(ShellEvent::DragDone(*effect.as_ref().unwrap_or(&0)));
                effect.map(drop)
            }
            Job::Drag { items, ui_thread } => {
                let effect = drag(&items, ui_thread, host);
                on_event(ShellEvent::DragDone(*effect.as_ref().unwrap_or(&0)));
                effect.map(drop)
            }
            Job::Pick { owner, title, folders, multi, tag, items } => pick(HWND(owner as *mut _), &title, folders, multi).map(|paths| {
                if !paths.is_empty() {
                    on_event(ShellEvent::Picked(tag, paths, items));
                }
            }),
        }
    };
    if let Err(message) = result
        && !message.is_empty() {
            on_event(ShellEvent::Failed(message));
        }
}

type Res = Result<(), String>;

pub(crate) fn err(e: windows::core::Error) -> String {
    let text = e.message();
    if text.trim().is_empty() { format!("{:#x}", e.code().0) } else { text }
}

struct Pidls(Vec<*mut ITEMIDLIST>);

impl Drop for Pidls {
    fn drop(&mut self) {
        for p in &self.0 {
            unsafe { CoTaskMemFree(Some(*p as _)) };
        }
    }
}

unsafe fn pidls(items: &[String]) -> Result<Pidls, String> {
    let mut out = Pidls(Vec::with_capacity(items.len()));
    for item in items {
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        unsafe { SHParseDisplayName(&HSTRING::from(item.as_str()), None, &mut pidl, 0, None) }.map_err(err)?;
        out.0.push(pidl);
    }
    Ok(out)
}

pub(crate) unsafe fn item_array(items: &[String]) -> Result<IShellItemArray, String> {
    let list = unsafe { pidls(items)? };
    let raw: Vec<*const ITEMIDLIST> = list.0.iter().map(|p| *p as *const _).collect();
    unsafe { SHCreateShellItemArrayFromIDLists(&raw) }.map_err(err)
}

pub(crate) unsafe fn shell_item(path: &str) -> Result<IShellItem, String> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }.map_err(err)
}

unsafe fn menu_for(folder: &str, items: &[String], owner: HWND) -> Result<IContextMenu, String> {
    unsafe {
        if items.is_empty() {
            let folder_item = shell_item(folder)?;
            let sf: IShellFolder = folder_item.BindToHandler(None, &BHID_SFObject).map_err(err)?;
            return sf.CreateViewObject(owner).map_err(err);
        }
        let array = item_array(items)?;
        array.BindToHandler(None, &BHID_SFUIObject).map_err(err)
    }
}

unsafe fn verb_of(menu: &IContextMenu, id: u32) -> String {
    let mut buf = [0u16; 128];
    let ok = unsafe {
        menu.GetCommandString((id - FIRST) as usize, 4 /* GCS_VERBW */, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32)
    };
    if ok.is_err() {
        return String::new();
    }
    crate::com::from_wide(&buf).to_lowercase()
}

#[allow(clippy::too_many_arguments)]
unsafe fn show_menu(
    folder: &str,
    items: &[String],
    x: i32,
    y: i32,
    extras: &[Extra],
    host: HWND,
    owner: HWND,
    extended: bool,
    on_event: &dyn Fn(ShellEvent),
) -> Res {
    unsafe {
        let menu = menu_for(folder, items, host)?;
        let hmenu = CreatePopupMenu().map_err(err)?;
        let mut flags = CMF_NORMAL | CMF_EXPLORE;
        if !items.is_empty() {
            flags |= CMF_CANRENAME;
        }
        if extended {
            flags |= CMF_EXTENDEDVERBS;
        }
        if let Err(e) = menu.QueryContextMenu(hmenu, 0, FIRST, LAST, flags).ok() {
            let _ = DestroyMenu(hmenu);
            return Err(err(e));
        }
        insert_extras(hmenu, extras);
        ACTIVE_MENU.with(|m| *m.borrow_mut() = Some(menu.clone()));
        let _ = SetForegroundWindow(host);
        let chosen = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, host, None).0 as u32;
        let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
        ACTIVE_MENU.with(|m| *m.borrow_mut() = None);
        let result = if chosen == 0 {
            Ok(())
        } else if chosen >= 0x7000 {
            on_event(ShellEvent::Extra(chosen, items.to_vec()));
            Ok(())
        } else {
            let verb = verb_of(&menu, chosen);
            if verb == "rename" && !items.is_empty() {
                on_event(ShellEvent::Rename(items[0].clone()));
                Ok(())
            } else {
                let dir = wide(folder);
                let info = CMINVOKECOMMANDINFOEX {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                    fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
                    hwnd: owner,
                    lpVerb: PCSTR((chosen - FIRST) as usize as *const u8),
                    lpVerbW: PCWSTR((chosen - FIRST) as usize as *const u16),
                    lpDirectoryW: PCWSTR(dir.as_ptr()),
                    nShow: SW_SHOWNORMAL.0,
                    ptInvoke: POINT { x, y },
                    ..Default::default()
                };
                let r = menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO).map_err(err);
                if r.is_ok() {
                    on_event(ShellEvent::Changed(folder.to_string()));
                }
                r
            }
        };
        let _ = DestroyMenu(hmenu);
        result
    }
}

/// Janela "Abrir" do Windows. Cancelar devolve uma lista vazia.
unsafe fn pick(owner: HWND, title: &str, folders: bool, multi: bool) -> Result<Vec<String>, String> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).map_err(err)?;
        let mut options = dialog.GetOptions().map_err(err)? | FOS_FORCEFILESYSTEM;
        if folders {
            options |= FOS_PICKFOLDERS;
        }
        if multi {
            options |= FOS_ALLOWMULTISELECT;
        }
        dialog.SetOptions(options).map_err(err)?;
        let _ = dialog.SetTitle(&HSTRING::from(title));
        if dialog.Show(Some(owner)).is_err() {
            return Ok(Vec::new()); // cancelado
        }
        let results = dialog.GetResults().map_err(err)?;
        let mut out = Vec::new();
        for i in 0..results.GetCount().map_err(err)? {
            let item = results.GetItemAt(i).map_err(err)?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(err)?;
            out.push(name.to_string().unwrap_or_default());
            CoTaskMemFree(Some(name.0 as _));
        }
        Ok(out)
    }
}

unsafe fn insert_extras(hmenu: HMENU, extras: &[Extra]) {
    if extras.is_empty() {
        return;
    }
    unsafe {
        for (pos, extra) in extras.iter().enumerate() {
            let label = wide(&extra.label);
            let _ = InsertMenuW(hmenu, pos as u32, MF_BYPOSITION | MF_STRING, extra.id as usize, PCWSTR(label.as_ptr()));
        }
        let _ = InsertMenuW(hmenu, extras.len() as u32, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
    }
}

/// Verbo do Shell sem mostrar o menu ("copy", "cut"): o Explorer põe os arquivos na área de
/// transferência do mesmo jeito que faz com Ctrl + C.
unsafe fn invoke_verb(items: &[String], verb: &'static str, host: HWND) -> Res {
    if items.is_empty() {
        return Ok(());
    }
    unsafe {
        let folder = Path::new(&items[0]).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let menu = menu_for(&folder, items, host)?;
        let hmenu = CreatePopupMenu().map_err(err)?;
        let _ = menu.QueryContextMenu(hmenu, 0, FIRST, LAST, CMF_NORMAL);
        let verb_a = format!("{verb}\0");
        let verb_w = wide(verb);
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE,
            hwnd: host,
            lpVerb: PCSTR(verb_a.as_ptr()),
            lpVerbW: PCWSTR(verb_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let r = menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO).map_err(err);
        let _ = DestroyMenu(hmenu);
        r
    }
}

pub(crate) unsafe fn operation(owner: HWND, flags: u32) -> Result<IFileOperation, String> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(err)?;
        op.SetOperationFlags(windows::Win32::UI::Shell::FILEOPERATION_FLAGS(flags)).map_err(err)?;
        if !owner.0.is_null() {
            let _ = op.SetOwnerWindow(owner);
        }
        Ok(op)
    }
}

unsafe fn perform(op: &IFileOperation) -> Res {
    unsafe {
        op.PerformOperations().map_err(err)?;
        if op.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false) {
            return Err(String::new()); // o usuário cancelou: nada a avisar
        }
    }
    Ok(())
}

/// Cola o que estiver na área de transferência (arquivos copiados ou recortados no Explorer, no
/// Ventude ou em qualquer app).
unsafe fn paste(folder: &str, owner: HWND) -> Res {
    unsafe {
        let data: IDataObject = OleGetClipboard().map_err(err)?;
        let moving = preferred_effect() & DROPEFFECT_MOVE.0 != 0;
        let op = operation(owner, FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOF_NOCONFIRMMKDIR)?;
        let dest = shell_item(folder)?;
        if moving {
            op.MoveItems(&data, &dest).map_err(err)?;
        } else {
            op.CopyItems(&data, &dest).map_err(err)?;
        }
        perform(&op)
    }
}

/// "Preferred DropEffect" da área de transferência (recortar = mover).
fn preferred_effect() -> u32 {
    unsafe {
        let format = RegisterClipboardFormatW(w!("Preferred DropEffect"));
        if format == 0 || IsClipboardFormatAvailable(format).is_err() {
            return 0;
        }
        if windows::Win32::System::DataExchange::OpenClipboard(None).is_err() {
            return 0;
        }
        let mut effect = 0;
        if let Ok(handle) = GetClipboardData(format) {
            let global = windows::Win32::Foundation::HGLOBAL(handle.0);
            let ptr = GlobalLock(global) as *const u32;
            if !ptr.is_null() {
                effect = *ptr;
                let _ = GlobalUnlock(global);
            }
        }
        let _ = windows::Win32::System::DataExchange::CloseClipboard();
        effect
    }
}

/// Arquivos copiados ou recortados na área de transferência (precisa de OLE na thread).
pub fn clipboard_files() -> Vec<String> {
    unsafe { OleGetClipboard() }.map(|data| crate::dragdrop::files_of(&data)).unwrap_or_default()
}

/// Os arquivos da área de transferência foram recortados (colar = mover)?
pub fn clipboard_is_cut() -> bool {
    preferred_effect() & DROPEFFECT_MOVE.0 != 0
}

/// Há arquivos para colar?
pub fn clipboard_has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() }
}

unsafe fn rename(path: &str, name: &str, owner: HWND) -> Res {
    let name = name.trim();
    if name.is_empty() || Path::new(path).file_name().is_some_and(|n| n.to_string_lossy() == name) {
        return Ok(());
    }
    unsafe {
        let op = operation(owner, FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOFX_EARLYFAILURE)?;
        let item = shell_item(path)?;
        op.RenameItem(&item, &HSTRING::from(name), None).map_err(err)?;
        perform(&op)
    }
}

/// Primeiro nome livre: "Nova pasta", "Nova pasta (2)"...
pub fn unique_name(folder: &str, base: &str) -> String {
    let dir = Path::new(folder);
    if !dir.join(base).exists() {
        return base.to_string();
    }
    let (stem, ext) = match base.rfind('.') {
        Some(i) if i > 0 => (&base[..i], &base[i..]),
        _ => (base, ""),
    };
    (2..10_000).map(|n| format!("{stem} ({n}){ext}")).find(|c| !dir.join(c).exists()).unwrap_or_else(|| base.into())
}

unsafe fn new_folder(folder: &str, name: &str, owner: HWND) -> Result<String, String> {
    let name = unique_name(folder, name);
    let full = Path::new(folder).join(&name).to_string_lossy().into_owned();
    let made = unsafe {
        operation(owner, FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOF_SILENT | FOF_NOCONFIRMMKDIR).and_then(|op| {
            let dest = shell_item(folder)?;
            op.NewItem(&dest, FILE_ATTRIBUTE_DIRECTORY, &HSTRING::from(name.as_str()), None, None).map_err(err)?;
            perform(&op)
        })
    };
    if made.is_err() || !Path::new(&full).is_dir() {
        std::fs::create_dir(&full).map_err(|e| e.to_string())?;
    }
    Ok(full)
}

/// `CMIC_MASK_SHIFT_DOWN` exposto para quem monta pedidos próprios.
pub const SHIFT_DOWN: u32 = CMIC_MASK_SHIFT_DOWN;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("ventude-shell-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Nova pasta")).unwrap();
        std::fs::write(dir.join("a.txt"), b"").unwrap();
        let folder = dir.to_string_lossy();
        assert_eq!(unique_name(&folder, "Nova pasta"), "Nova pasta (2)");
        assert_eq!(unique_name(&folder, "a.txt"), "a (2).txt");
        assert_eq!(unique_name(&folder, "livre"), "livre");
        let _ = std::fs::remove_dir_all(dir);
    }
}
