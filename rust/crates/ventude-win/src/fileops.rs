//! Copiar, mover e excluir com a interface do Ventude: o `IFileOperation` roda calado (sem a janela
//! de progresso nem as caixas de erro do Windows) numa thread própria, e o progresso, os erros e o
//! fim voltam como [`Event`]. Conflitos de nome são resolvidos antes (o app pergunta com a própria
//! janela e escolhe [`Conflict`]). Quando falta permissão, o app pode repetir com `windows_ui`, e aí
//! o Windows pede a elevação como sempre.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_ABORT, HWND};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem, SHERB_NOCONFIRMATION, SHEmptyRecycleBinW,
    SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
};
use windows::core::{HRESULT, PCWSTR};
use windows_core::{Ref, implement};

use crate::com::ComApartment;
use crate::shell::{err, item_array, operation, shell_item};

const FOF_SILENT: u32 = 0x0004;
const FOF_RENAMEONCOLLISION: u32 = 0x0008;
const FOF_NOCONFIRMATION: u32 = 0x0010;
const FOF_ALLOWUNDO: u32 = 0x0040;
const FOF_NOCONFIRMMKDIR: u32 = 0x0200;
const FOF_NOERRORUI: u32 = 0x0400;
const FOF_WANTNUKEWARNING: u32 = 0x4000;
const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
const FOFX_ADDUNDORECORD: u32 = 0x2000_0000;

/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`: o que o motor de cópia entende como "pare".
const CANCELLED: HRESULT = HRESULT(0x8007_04C7_u32 as i32);
const ACCESS_DENIED: HRESULT = HRESULT(0x8007_0005_u32 as i32);
/// `COPYENGINE_E_*` de acesso negado (origem/destino exigem administrador).
const DENIED_CODES: [u32; 6] = [0x8027_0021, 0x8027_0022, 0x8027_0023, 0x8027_0024, 0x8027_0025, 0x8027_0026];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Copy,
    Move,
    /// Para a Lixeira (com desfazer).
    Recycle,
    /// Excluir de vez (o app já confirmou).
    Delete,
}

/// O que fazer quando o nome já existe no destino.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Replace,
    /// "Arquivo (2).txt", como o "Manter os dois" do Windows.
    KeepBoth,
    /// Deixa o Windows perguntar (só com `windows_ui`).
    Windows,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub kind: Kind,
    pub sources: Vec<String>,
    /// Pasta de destino (vazio para excluir).
    pub dest: String,
    pub conflict: Conflict,
    /// Com as janelas do Windows (progresso, erros, elevação). Sem: tudo pelo app.
    pub windows_ui: bool,
    pub owner: isize,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub id: u64,
    pub request: Request,
    /// Itens que falharam: (caminho, motivo).
    pub failed: Vec<(String, String)>,
    /// Origens (do pedido) que precisam de administrador.
    pub denied: Vec<String>,
    pub aborted: bool,
    /// Itens que deram certo (contando os de dentro das pastas).
    pub done: usize,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// (operação, feito, total, item atual). Total em "unidades" do Windows (bytes ou itens).
    Progress(u64, u32, u32, String),
    Finished(Outcome),
}

/// Começa a operação numa thread própria. Devolve a chave para cancelar.
pub fn start(id: u64, request: Request, on_event: impl Fn(Event) + Send + Sync + 'static) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let on_event: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(on_event);
    let spawned = std::thread::Builder::new().name("ventude-fileop".into()).spawn(move || {
        let _com = ComApartment::sta();
        let outcome = run(id, request, flag, on_event.clone());
        on_event(Event::Finished(outcome));
    });
    if spawned.is_err() {
        cancel.store(true, Ordering::Relaxed);
    }
    cancel
}

/// Nomes de `sources` que já existem em `dest` (fora os que já estão nela: copiar na própria pasta
/// vira "- Cópia" e mover nela não faz nada).
pub fn collisions(sources: &[String], dest: &str) -> Vec<String> {
    let dest_dir = Path::new(dest);
    sources
        .iter()
        .filter(|s| !Path::new(s).parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(dest)))
        .filter_map(|s| Path::new(s).file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|name| dest_dir.join(name).exists())
        .collect()
}

/// Esvazia a Lixeira sem a pergunta do Windows (o app já perguntou).
pub fn empty_recycle_bin(owner: isize) -> Result<(), String> {
    unsafe { SHEmptyRecycleBinW(Some(HWND(owner as *mut _)), PCWSTR::null(), SHERB_NOCONFIRMATION) }.map_err(err)
}

fn flags(request: &Request) -> u32 {
    let quiet = if request.windows_ui { 0 } else { FOF_SILENT | FOF_NOERRORUI };
    match request.kind {
        Kind::Recycle => {
            // NUKEWARNING: o que não cabe na Lixeira (disco sem Lixeira, grande demais) ainda pergunta.
            FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOFX_ADDUNDORECORD | quiet
        }
        Kind::Delete => FOF_NOCONFIRMATION | quiet,
        Kind::Copy | Kind::Move => {
            let same = request
                .sources
                .iter()
                .all(|s| Path::new(s).parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(&request.dest)));
            let conflict = match request.conflict {
                _ if same => FOF_RENAMEONCOLLISION,
                Conflict::Replace => FOF_NOCONFIRMATION,
                Conflict::KeepBoth => FOF_RENAMEONCOLLISION,
                Conflict::Windows => 0,
            };
            FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOF_NOCONFIRMMKDIR | conflict | quiet
        }
    }
}

fn run(id: u64, request: Request, cancel: Arc<AtomicBool>, on_event: Arc<dyn Fn(Event) + Send + Sync>) -> Outcome {
    let mut outcome = Outcome { id, request: request.clone(), failed: Vec::new(), denied: Vec::new(), aborted: false, done: 0 };
    if request.sources.is_empty() {
        return outcome;
    }
    // Mover para a própria pasta: nada a fazer.
    if request.kind == Kind::Move
        && request.sources.iter().all(|s| Path::new(s).parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(&request.dest)))
    {
        return outcome;
    }
    let sink_state: Arc<Mutex<SinkState>> = Arc::default();
    let result: Result<(), String> = unsafe {
        (|| {
            let op = operation(HWND(request.owner as *mut _), flags(&request))?;
            let sink: IFileOperationProgressSink =
                Sink { id, cancel: cancel.clone(), on_event: on_event.clone(), state: Arc::clone(&sink_state) }.into();
            let cookie = op.Advise(&sink).map_err(err)?;
            let array = item_array(&request.sources)?;
            let queued = match request.kind {
                Kind::Copy => op.CopyItems(&array, &shell_item(&request.dest)?),
                Kind::Move => op.MoveItems(&array, &shell_item(&request.dest)?),
                Kind::Recycle | Kind::Delete => op.DeleteItems(&array),
            };
            queued.map_err(err)?;
            let performed = op.PerformOperations();
            let _ = op.Unadvise(cookie);
            outcome.aborted = op.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false) || cancel.load(Ordering::Relaxed);
            match performed {
                Err(e) if e.code() == CANCELLED || e.code() == E_ABORT => {
                    outcome.aborted = true;
                    Ok(())
                }
                other => other.map_err(err),
            }
        })()
    };
    let state = std::mem::take(&mut *sink_state.lock().unwrap_or_else(|e| e.into_inner()));
    outcome.done = state.done;
    outcome.failed = state.failed;
    let denied: Vec<String> = state.denied;
    outcome.denied = request
        .sources
        .iter()
        .filter(|s| denied.iter().any(|d| d.eq_ignore_ascii_case(s) || is_inside(d, s)))
        .cloned()
        .collect();
    if let Err(message) = result
        && !message.is_empty()
        && outcome.failed.is_empty()
    {
        outcome.failed.push((String::new(), message));
    }
    outcome
}

fn is_inside(path: &str, folder: &str) -> bool {
    let (p, f) = (path.to_lowercase(), folder.to_lowercase());
    p.len() > f.len() && p.starts_with(&f) && p[f.len()..].starts_with('\\')
}

#[derive(Default)]
struct SinkState {
    failed: Vec<(String, String)>,
    denied: Vec<String>,
    done: usize,
}

#[implement(IFileOperationProgressSink)]
struct Sink {
    id: u64,
    cancel: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(Event) + Send + Sync>,
    state: Arc<Mutex<SinkState>>,
}

thread_local! {
    static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    static CURRENT: RefCell<String> = const { RefCell::new(String::new()) };
}

fn path_of(item: Ref<IShellItem>) -> String {
    let Some(item) = item.as_ref() else { return String::new() };
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).or_else(|_| item.GetDisplayName(SIGDN_NORMALDISPLAY));
        match name {
            Ok(p) => {
                let text = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                text
            }
            Err(_) => String::new(),
        }
    }
}

impl Sink_Impl {
    fn check(&self) -> windows_core::Result<()> {
        if self.cancel.load(Ordering::Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
    }

    fn before(&self, item: Ref<IShellItem>) -> windows_core::Result<()> {
        let path = path_of(item);
        let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(path);
        CURRENT.with(|c| *c.borrow_mut() = name);
        self.check()
    }

    fn after(&self, item: Ref<IShellItem>, hr: HRESULT) -> windows_core::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if hr.is_ok() {
            state.done += 1;
        } else if hr != CANCELLED && hr != E_ABORT {
            let path = path_of(item);
            if hr == ACCESS_DENIED || DENIED_CODES.contains(&(hr.0 as u32)) {
                state.denied.push(path.clone());
            }
            let reason = windows::core::Error::from(hr).message();
            let reason = if reason.trim().is_empty() { format!("erro {:#x}", hr.0) } else { reason.trim().to_string() };
            state.failed.push((path, reason));
        }
        drop(state);
        self.check()
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> windows_core::Result<()> {
        LAST.with(|l| l.set(None));
        Ok(())
    }

    fn FinishOperations(&self, _hr: HRESULT) -> windows_core::Result<()> {
        Ok(())
    }

    fn PreRenameItem(&self, _f: u32, item: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.before(item)
    }

    fn PostRenameItem(&self, _f: u32, item: Ref<IShellItem>, _n: &PCWSTR, hr: HRESULT, _new: Ref<IShellItem>) -> windows_core::Result<()> {
        self.after(item, hr)
    }

    fn PreMoveItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.before(item)
    }

    fn PostMoveItem(
        &self,
        _f: u32,
        item: Ref<IShellItem>,
        _d: Ref<IShellItem>,
        _n: &PCWSTR,
        hr: HRESULT,
        _new: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        self.after(item, hr)
    }

    fn PreCopyItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.before(item)
    }

    fn PostCopyItem(
        &self,
        _f: u32,
        item: Ref<IShellItem>,
        _d: Ref<IShellItem>,
        _n: &PCWSTR,
        hr: HRESULT,
        _new: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        self.after(item, hr)
    }

    fn PreDeleteItem(&self, _f: u32, item: Ref<IShellItem>) -> windows_core::Result<()> {
        self.before(item)
    }

    fn PostDeleteItem(&self, _f: u32, item: Ref<IShellItem>, hr: HRESULT, _new: Ref<IShellItem>) -> windows_core::Result<()> {
        self.after(item, hr)
    }

    fn PreNewItem(&self, _f: u32, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.check()
    }

    fn PostNewItem(
        &self,
        _f: u32,
        _d: Ref<IShellItem>,
        _n: &PCWSTR,
        _t: &PCWSTR,
        _a: u32,
        _hr: HRESULT,
        _new: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn UpdateProgress(&self, total: u32, so_far: u32) -> windows_core::Result<()> {
        let now = Instant::now();
        let due = LAST.with(|l| l.get().is_none_or(|t| now.duration_since(t) >= Duration::from_millis(120)));
        if due || so_far >= total {
            LAST.with(|l| l.set(Some(now)));
            let item = CURRENT.with(|c| c.borrow().clone());
            (self.on_event)(Event::Progress(self.id, so_far, total, item));
        }
        self.check()
    }

    fn ResetTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ventude-fileops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait(request: Request) -> Outcome {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        start(1, request, move |event| {
            if let Event::Finished(outcome) = event {
                let _ = tx.lock().unwrap().send(outcome);
            }
        });
        rx.recv_timeout(Duration::from_secs(30)).expect("operação terminou")
    }

    #[test]
    fn copy_keep_both_and_replace() {
        let dir = temp("copy");
        let (src, dst) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("x.txt"), b"novo").unwrap();
        std::fs::write(dst.join("x.txt"), b"velho").unwrap();
        let sources = vec![src.join("x.txt").to_string_lossy().into_owned()];
        let dest = dst.to_string_lossy().into_owned();
        assert_eq!(collisions(&sources, &dest), vec!["x.txt".to_string()]);

        let base = Request { kind: Kind::Copy, sources: sources.clone(), dest: dest.clone(), conflict: Conflict::KeepBoth, windows_ui: false, owner: 0 };
        let out = wait(base.clone());
        assert!(out.failed.is_empty(), "{:?}", out.failed);
        assert_eq!(std::fs::read(dst.join("x.txt")).unwrap(), b"velho");
        let renamed: Vec<_> = std::fs::read_dir(&dst).unwrap().flatten().filter(|e| e.file_name() != "x.txt").collect();
        assert_eq!(renamed.len(), 1);

        let out = wait(Request { conflict: Conflict::Replace, ..base });
        assert!(out.failed.is_empty());
        assert_eq!(std::fs::read(dst.join("x.txt")).unwrap(), b"novo");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn delete_reports_missing() {
        let dir = temp("delete");
        std::fs::write(dir.join("y.txt"), b"1").unwrap();
        let out = wait(Request {
            kind: Kind::Delete,
            sources: vec![dir.join("y.txt").to_string_lossy().into_owned()],
            dest: String::new(),
            conflict: Conflict::Replace,
            windows_ui: false,
            owner: 0,
        });
        assert!(out.failed.is_empty(), "{:?}", out.failed);
        assert!(!dir.join("y.txt").exists());
        // Mover para a própria pasta não faz nada.
        std::fs::write(dir.join("z.txt"), b"1").unwrap();
        let out = wait(Request {
            kind: Kind::Move,
            sources: vec![dir.join("z.txt").to_string_lossy().into_owned()],
            dest: dir.to_string_lossy().into_owned(),
            conflict: Conflict::Replace,
            windows_ui: false,
            owner: 0,
        });
        assert!(out.failed.is_empty() && dir.join("z.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
