//! Arrastar e soltar com o resto do Windows (OLE): soltar arquivos vindos do Explorer, da área de
//! trabalho ou de qualquer app numa janela do Ventude, com a imagem de arrasto do Windows por cima.
//! O arrasto para fora fica em [`crate::shell::Shell::drag`].

use std::cell::{Cell, RefCell};
use std::path::Path;

use windows::Win32::Foundation::{HWND, POINT, POINTL};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropTarget,
    IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};

const MK_ALT: MODIFIERKEYS_FLAGS = MODIFIERKEYS_FLAGS(0x20);
use windows::Win32::UI::Shell::{CLSID_DragDropHelper, DragQueryFileW, HDROP, IDropTargetHelper};
use windows_core::{Ref, implement};

/// Onde o arrasto está agora: a pasta de destino (ou nenhuma) e quem decide é quem chama.
pub struct DropCallbacks {
    /// Ponto de tela (pixels físicos) -> pasta onde soltaria. `None` = não aceita ali.
    pub target: Box<dyn Fn(i32, i32) -> Option<String>>,
    /// O arrasto saiu da janela ou terminou (apagar o destaque).
    pub leave: Box<dyn Fn()>,
    /// Soltou: arquivos, pasta de destino e se é para mover (senão copia).
    pub dropped: Box<dyn Fn(Vec<String>, String, bool)>,
}

#[implement(IDropTarget)]
struct Target {
    hwnd: HWND,
    callbacks: DropCallbacks,
    files: RefCell<Vec<String>>,
    allowed: Cell<DROPEFFECT>,
    helper: Option<IDropTargetHelper>,
}

// Registrado e chamado só na thread da janela (STA): o COM entrega as chamadas nela.
unsafe impl Send for Target {}
unsafe impl Sync for Target {}

/// Arquivos (`CF_HDROP`) de um objeto de dados arrastado.
pub fn files_of(data: &IDataObject) -> Vec<String> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut out = Vec::new();
    unsafe {
        let Ok(mut medium) = data.GetData(&format) else { return out };
        let drop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        for i in 0..count {
            let len = DragQueryFileW(drop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(drop, i, Some(&mut buf));
            out.push(crate::com::from_wide(&buf));
        }
        ReleaseStgMedium(&mut medium);
    }
    out
}

fn same_volume(a: &str, b: &str) -> bool {
    let root = |p: &str| -> String {
        let p = Path::new(p);
        p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).unwrap_or_default()
    };
    root(a) == root(b)
}

/// O mesmo critério do Explorer: Ctrl copia, Shift move, Alt cria atalho (aqui, copia); sem tecla,
/// move no mesmo disco e copia entre discos.
fn choose(files: &[String], dest: &str, keys: MODIFIERKEYS_FLAGS, allowed: DROPEFFECT) -> DROPEFFECT {
    let wanted = if keys.0 & MK_CONTROL.0 != 0 && keys.0 & MK_SHIFT.0 == 0 {
        DROPEFFECT_COPY
    } else if keys.0 & MK_SHIFT.0 != 0 && keys.0 & MK_CONTROL.0 == 0 {
        DROPEFFECT_MOVE
    } else if keys.0 & MK_ALT.0 != 0 {
        DROPEFFECT_COPY
    } else if files.iter().all(|f| same_volume(f, dest)) {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    // Soltar uma pasta nela mesma (ou dentro dela) não faz sentido.
    let dest_l = dest.to_lowercase();
    if files.iter().any(|f| {
        let f = f.to_lowercase();
        dest_l == f || dest_l.starts_with(&format!("{}\\", f.trim_end_matches('\\')))
    }) {
        return DROPEFFECT_NONE;
    }
    // Mover para a pasta onde já estão: nada a fazer.
    if wanted == DROPEFFECT_MOVE
        && files.iter().all(|f| Path::new(f).parent().is_some_and(|p| p.as_os_str().to_string_lossy().eq_ignore_ascii_case(dest)))
    {
        return DROPEFFECT_NONE;
    }
    if allowed.0 & wanted.0 != 0 {
        wanted
    } else if allowed.0 & DROPEFFECT_COPY.0 != 0 {
        DROPEFFECT_COPY
    } else if allowed.0 & DROPEFFECT_MOVE.0 != 0 {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_NONE
    }
}

impl Target_Impl {
    fn evaluate(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL) -> (DROPEFFECT, Option<String>) {
        let files = self.files.borrow();
        if files.is_empty() {
            return (DROPEFFECT_NONE, None);
        }
        match (self.callbacks.target)(pt.x, pt.y) {
            Some(dest) => (choose(&files, &dest, keys, self.allowed.get()), Some(dest)),
            None => (DROPEFFECT_NONE, None),
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows_core::Result<()> {
        let files = data.as_ref().map(files_of).unwrap_or_default();
        *self.files.borrow_mut() = files;
        unsafe {
            self.allowed.set(*effect);
            let (chosen, _) = self.evaluate(keys, pt);
            *effect = chosen;
            if let (Some(helper), Some(data)) = (&self.helper, data.as_ref()) {
                let _ = helper.DragEnter(self.hwnd, data, &POINT { x: pt.x, y: pt.y }, chosen);
            }
        }
        Ok(())
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows_core::Result<()> {
        unsafe {
            self.allowed.set(*effect);
            let (chosen, _) = self.evaluate(keys, pt);
            *effect = chosen;
            if let Some(helper) = &self.helper {
                let _ = helper.DragOver(&POINT { x: pt.x, y: pt.y }, chosen);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows_core::Result<()> {
        self.files.borrow_mut().clear();
        if let Some(helper) = &self.helper {
            unsafe {
                let _ = helper.DragLeave();
            }
        }
        (self.callbacks.leave)();
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows_core::Result<()> {
        unsafe {
            self.allowed.set(*effect);
            let (chosen, dest) = self.evaluate(keys, pt);
            *effect = chosen;
            if let (Some(helper), Some(data)) = (&self.helper, data.as_ref()) {
                let _ = helper.Drop(data, &POINT { x: pt.x, y: pt.y }, chosen);
            }
            let files = std::mem::take(&mut *self.files.borrow_mut());
            (self.callbacks.leave)();
            if let Some(dest) = dest.filter(|_| chosen != DROPEFFECT_NONE) {
                (self.callbacks.dropped)(files, dest, chosen == DROPEFFECT_MOVE);
            }
        }
        Ok(())
    }
}

/// Troca o alvo de soltar da janela (o do winit só entrega caminhos, sem posição nem efeito) pelo
/// do Ventude. Chame na thread da janela, com OLE inicializado.
pub fn register(hwnd: isize, callbacks: DropCallbacks) -> windows_core::Result<()> {
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        let helper: Option<IDropTargetHelper> = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
        let target: IDropTarget = Target {
            hwnd,
            callbacks,
            files: RefCell::new(Vec::new()),
            allowed: Cell::new(DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK),
            helper,
        }
        .into();
        let _ = RevokeDragDrop(hwnd);
        RegisterDragDrop(hwnd, &target)
    }
}

/// Texto (`CF_UNICODETEXT`) de um objeto de dados arrastado (links do navegador chegam assim).
pub fn text_of(data: &IDataObject) -> Option<String> {
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    let format = FORMATETC {
        cfFormat: CF_UNICODETEXT.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe {
        let mut medium = data.GetData(&format).ok()?;
        let global = medium.u.hGlobal;
        let size = GlobalSize(global) / 2;
        let ptr = GlobalLock(global) as *const u16;
        let text = (!ptr.is_null()).then(|| {
            let wide = std::slice::from_raw_parts(ptr, size);
            String::from_utf16_lossy(&wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())])
        });
        let _ = GlobalUnlock(global);
        ReleaseStgMedium(&mut medium);
        text.filter(|t| !t.trim().is_empty())
    }
}

/// O que foi solto numa janela que aceita de tudo (a ilha): arquivos e/ou texto (links incluídos).
#[derive(Debug, Clone, Default)]
pub struct Dropped {
    pub files: Vec<String>,
    pub text: Option<String>,
}

impl Dropped {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.text.is_none()
    }
}

/// O arrasto entrou (com o que vem) ou se mexeu: ponto de tela (pixels físicos). `false` recusa ali.
pub type OverFn = Box<dyn Fn(&Dropped, i32, i32) -> bool>;

pub struct AnyDropCallbacks {
    pub over: OverFn,
    pub leave: Box<dyn Fn()>,
    pub dropped: Box<dyn Fn(Dropped, i32, i32)>,
}

#[implement(IDropTarget)]
struct AnyTarget {
    hwnd: HWND,
    callbacks: AnyDropCallbacks,
    content: RefCell<Dropped>,
    helper: Option<IDropTargetHelper>,
}

unsafe impl Send for AnyTarget {}
unsafe impl Sync for AnyTarget {}

impl AnyTarget_Impl {
    fn effect(&self, pt: &POINTL, allowed: DROPEFFECT) -> DROPEFFECT {
        let content = self.content.borrow();
        if content.is_empty() || !(self.callbacks.over)(&content, pt.x, pt.y) {
            return DROPEFFECT_NONE;
        }
        if allowed.0 & DROPEFFECT_COPY.0 != 0 {
            DROPEFFECT_COPY
        } else if allowed.0 & DROPEFFECT_LINK.0 != 0 {
            DROPEFFECT_LINK
        } else {
            DROPEFFECT_NONE
        }
    }
}

impl IDropTarget_Impl for AnyTarget_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows_core::Result<()> {
        *self.content.borrow_mut() = Dropped { files: data.as_ref().map(files_of).unwrap_or_default(), text: data.as_ref().and_then(text_of) };
        unsafe {
            let chosen = self.effect(pt, *effect);
            *effect = chosen;
            if let (Some(helper), Some(data)) = (&self.helper, data.as_ref()) {
                let _ = helper.DragEnter(self.hwnd, data, &POINT { x: pt.x, y: pt.y }, chosen);
            }
        }
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows_core::Result<()> {
        unsafe {
            let chosen = self.effect(pt, *effect);
            *effect = chosen;
            if let Some(helper) = &self.helper {
                let _ = helper.DragOver(&POINT { x: pt.x, y: pt.y }, chosen);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows_core::Result<()> {
        *self.content.borrow_mut() = Dropped::default();
        if let Some(helper) = &self.helper {
            unsafe {
                let _ = helper.DragLeave();
            }
        }
        (self.callbacks.leave)();
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows_core::Result<()> {
        unsafe {
            let chosen = self.effect(pt, *effect);
            *effect = chosen;
            if let (Some(helper), Some(data)) = (&self.helper, data.as_ref()) {
                let _ = helper.Drop(data, &POINT { x: pt.x, y: pt.y }, chosen);
            }
        }
        let content = std::mem::take(&mut *self.content.borrow_mut());
        (self.callbacks.leave)();
        if chosen_ok(unsafe { *effect }) {
            (self.callbacks.dropped)(content, pt.x, pt.y);
        }
        Ok(())
    }
}

fn chosen_ok(effect: DROPEFFECT) -> bool {
    effect != DROPEFFECT_NONE
}

/// Alvo de soltar que aceita arquivos, links e texto (a ilha). Chame na thread da janela, com OLE.
pub fn register_any(hwnd: isize, callbacks: AnyDropCallbacks) -> windows_core::Result<()> {
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        let helper: Option<IDropTargetHelper> = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
        let target: IDropTarget = AnyTarget { hwnd, callbacks, content: RefCell::new(Dropped::default()), helper }.into();
        let _ = RevokeDragDrop(hwnd);
        RegisterDragDrop(hwnd, &target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_like_explorer() {
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let none = MODIFIERKEYS_FLAGS(0);
        let files = vec![r"C:\a\x.txt".to_string()];
        assert_eq!(choose(&files, r"C:\b", none, all), DROPEFFECT_MOVE);
        assert_eq!(choose(&files, r"D:\b", none, all), DROPEFFECT_COPY);
        assert_eq!(choose(&files, r"C:\b", MK_CONTROL, all), DROPEFFECT_COPY);
        assert_eq!(choose(&files, r"D:\b", MK_SHIFT, all), DROPEFFECT_MOVE);
        assert_eq!(choose(&files, r"C:\a", none, all), DROPEFFECT_NONE);
        assert_eq!(choose(&files, r"C:\a", MK_CONTROL, all), DROPEFFECT_COPY);
        let folder = vec![r"C:\a".to_string()];
        assert_eq!(choose(&folder, r"C:\a\sub", none, all), DROPEFFECT_NONE);
        assert_eq!(choose(&files, r"C:\b", none, DROPEFFECT_COPY), DROPEFFECT_COPY);
    }
}
