//! Tecla Windows do Ventude Shell (hook de teclado de baixo nível numa thread própria). Porta de
//! `WinKeyLogic`/`KeyboardHook` de `services/system.py`:
//!
//! - Win sozinha (apertou e soltou): abre o Lançador e não deixa o Iniciar abrir (`Start`).
//! - Win + S: Lançador (`Search`), engolindo o S. Win + A: Controles (`Controls`).
//! - Win + 1..9 (ou Win + Shift + 1..9): slot N da Doca (`Slot(n, nova_janela)`).
//! - Win + qualquer outra tecla segue para o Windows. Win 3 vezes seguidas: `Triple`.
//!
//! Teclas injetadas por programas (inclusive pelo próprio Ventude) passam direto.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_A: u32 = 0x41;
const VK_S: u32 = 0x53;
const MASK_VK: u16 = 0xE8; // tecla sem uso: no meio do Win, faz o Windows achar que foi um atalho
const TRIPLE_GAP: Duration = Duration::from_millis(450);
const MODIFIERS: [u32; 9] = [0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5];
const SHIFT_KEYS: [u32; 3] = [0x10, 0xA0, 0xA1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Start,
    Search,
    Controls,
    Triple,
    Slot(u8, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Out {
    Pass,
    Block,
}

/// O que está ligado: "launcher", "controls", "slots", "triple".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Features {
    pub launcher: bool,
    pub controls: bool,
    pub slots: bool,
    pub triple: bool,
}

impl Features {
    pub fn any(&self) -> bool {
        self.launcher || self.controls || self.slots || self.triple
    }
}

/// A máquina de estados (testável sem hook).
#[derive(Debug, Default)]
pub struct WinKeyLogic {
    pub features: Features,
    wins: HashSet<u32>,
    mods: HashSet<u32>,
    combo: bool,
    swallowed: bool,
    down_swallowed: HashSet<u32>,
    taps: Vec<Instant>,
}

impl WinKeyLogic {
    pub fn new(features: Features) -> Self {
        Self { features, ..Default::default() }
    }

    fn tap(&mut self, now: Instant) -> bool {
        self.taps.retain(|t| now.duration_since(*t) <= TRIPLE_GAP * 2);
        self.taps.push(now);
        let n = self.taps.len();
        if n >= 3 {
            let r = &self.taps[n - 3..];
            if r[1].duration_since(r[0]) <= TRIPLE_GAP && r[2].duration_since(r[1]) <= TRIPLE_GAP {
                self.taps.clear();
                return true;
            }
        }
        false
    }

    /// Perdemos o "soltar" do Win (ex.: a tela do UAC): não engole a próxima tecla.
    fn forget_wins(&mut self) {
        self.wins.clear();
    }

    fn swallow(&mut self, vk: u32, down: bool, event: Option<KeyEvent>) -> (Out, Option<KeyEvent>) {
        if down {
            let first = self.down_swallowed.insert(vk);
            self.swallowed = true;
            self.combo = true;
            (Out::Block, if first { event } else { None })
        } else {
            self.down_swallowed.remove(&vk);
            (Out::Block, None)
        }
    }

    fn feed(&mut self, vk: u32, down: bool, injected: bool, now: Instant) -> (Out, Option<KeyEvent>, bool) {
        if injected {
            return (Out::Pass, None, false);
        }
        if MODIFIERS.contains(&vk) {
            if down {
                self.mods.insert(vk);
                if !self.wins.is_empty() {
                    self.combo = true;
                }
            } else {
                self.mods.remove(&vk);
            }
            return (Out::Pass, None, false);
        }
        if vk == VK_LWIN || vk == VK_RWIN {
            if down {
                if self.wins.is_empty() {
                    self.combo = !self.mods.is_empty();
                    self.swallowed = false;
                    self.down_swallowed.clear();
                }
                self.wins.insert(vk);
                return (Out::Pass, None, false);
            }
            self.wins.remove(&vk);
            if !self.wins.is_empty() {
                return (Out::Pass, None, false);
            }
            self.down_swallowed.clear();
            if self.swallowed {
                self.taps.clear();
                return (Out::Block, None, true); // máscara
            }
            if self.combo {
                self.taps.clear();
                return (Out::Pass, None, false);
            }
            if self.features.triple && self.tap(now) {
                return (Out::Block, Some(KeyEvent::Triple), true);
            }
            if self.features.launcher {
                return (Out::Block, Some(KeyEvent::Start), true);
            }
            return (Out::Pass, None, false);
        }
        if self.wins.is_empty() {
            if !down && self.down_swallowed.remove(&vk) {
                return (Out::Block, None, false);
            }
            return (Out::Pass, None, false);
        }
        let no_mods = self.mods.is_empty();
        if vk == VK_S && no_mods && self.features.launcher {
            let (o, e) = self.swallow(vk, down, Some(KeyEvent::Search));
            return (o, e, false);
        }
        if vk == VK_A && no_mods && self.features.controls {
            let (o, e) = self.swallow(vk, down, Some(KeyEvent::Controls));
            return (o, e, false);
        }
        let only_shift = self.mods.iter().all(|m| SHIFT_KEYS.contains(m));
        if (0x31..=0x39).contains(&vk) && only_shift && self.features.slots {
            let shifted = !self.mods.is_empty();
            let (o, e) = self.swallow(vk, down, Some(KeyEvent::Slot((vk - 0x30) as u8, shifted)));
            return (o, e, false);
        }
        self.combo = true;
        (Out::Pass, None, false)
    }
}

/// Máscara (desce/sobe) + soltar o Win numa chamada só: o Iniciar não abre e o Win não fica preso.
fn release_win_masked(win_vk: u32) {
    let key = |vk: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let events = [
        key(MASK_VK, KEYBD_EVENT_FLAGS(0)),
        key(MASK_VK, KEYEVENTF_KEYUP),
        key(win_vk as u16, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY),
    ];
    let sent = unsafe { SendInput(&events, std::mem::size_of::<INPUT>() as i32) };
    if sent < 3 {
        let up = [key(win_vk as u16, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
        unsafe { SendInput(&up, std::mem::size_of::<INPUT>() as i32) };
    }
}

/// Aperta uma combinação (todas descem, depois sobem ao contrário): `[0x5B, 0x50]` = Win + P.
pub fn send_combo(vks: &[u16]) {
    let key = |vk: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let ext = |vk: u16| if matches!(vk, 0x5B | 0x5C) { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let mut events: Vec<INPUT> = vks.iter().map(|vk| key(*vk, ext(*vk))).collect();
    events.extend(vks.iter().rev().map(|vk| key(*vk, KEYEVENTF_KEYUP | ext(*vk))));
    unsafe { SendInput(&events, std::mem::size_of::<INPUT>() as i32) };
}

type Handler = Box<dyn Fn(KeyEvent) + Send + Sync>;

struct HookState {
    logic: Mutex<WinKeyLogic>,
    handler: Handler,
}

static STATE: OnceLock<Mutex<Option<Arc<HookState>>>> = OnceLock::new();

fn state() -> Option<Arc<HookState>> {
    STATE.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn win_held() -> bool {
    [VK_LWIN, VK_RWIN].iter().any(|vk| unsafe { GetAsyncKeyState(*vk as i32) } < 0)
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == 0
        && let Some(st) = state()
    {
        let data = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
        let injected = data.flags.0 & LLKHF_INJECTED.0 != 0;
        let vk = data.vkCode;
        let (out, event, mask) = {
            let mut logic = st.logic.lock().unwrap_or_else(|e| e.into_inner());
            if !logic.wins.is_empty() && vk != VK_LWIN && vk != VK_RWIN && !win_held() {
                logic.forget_wins();
            }
            logic.feed(vk, down, injected, Instant::now())
        };
        if mask {
            release_win_masked(vk);
        }
        if let Some(event) = event {
            (st.handler)(event);
        }
        if out == Out::Block {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) }
}

/// O hook instalado. Soltar (`drop`) desinstala.
pub struct KeyboardHook {
    thread_id: Arc<AtomicU32>,
    worker: Option<thread::JoinHandle<()>>,
}

impl KeyboardHook {
    /// Instala o hook; `handler` roda na thread do hook (mande o trabalho para a interface).
    pub fn install(features: Features, handler: impl Fn(KeyEvent) + Send + Sync + 'static) -> Option<Self> {
        *STATE.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Arc::new(HookState { logic: Mutex::new(WinKeyLogic::new(features)), handler: Box::new(handler) }));
        let thread_id = Arc::new(AtomicU32::new(0));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
        let tid = thread_id.clone();
        let worker = thread::Builder::new()
            .name("ventude-teclas".into())
            .spawn(move || unsafe {
                tid.store(GetCurrentThreadId(), Ordering::SeqCst);
                let module = GetModuleHandleW(None).ok();
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module.map(Into::into), 0);
                let _ = ready_tx.send(hook.is_ok());
                let Ok(hook) = hook else { return };
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
            })
            .ok()?;
        if !ready_rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false) {
            log::warn!("Não deu para instalar o atalho da tecla Windows");
            return None;
        }
        Some(Self { thread_id, worker: Some(worker) })
    }

    pub fn set_features(&self, features: Features) {
        if let Some(st) = state() {
            st.logic.lock().unwrap_or_else(|e| e.into_inner()).features = features;
        }
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        let id = self.thread_id.load(Ordering::SeqCst);
        if id != 0 {
            unsafe {
                let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        *STATE.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Features {
        Features { launcher: true, controls: true, slots: true, triple: true }
    }

    fn press(l: &mut WinKeyLogic, vk: u32, now: Instant) -> Vec<(Out, Option<KeyEvent>)> {
        let a = l.feed(vk, true, false, now);
        let b = l.feed(vk, false, false, now);
        vec![(a.0, a.1), (b.0, b.1)]
    }

    #[test]
    fn win_alone_opens_launcher() {
        let mut l = WinKeyLogic::new(Features { launcher: true, ..Default::default() });
        let now = Instant::now();
        assert_eq!(press(&mut l, VK_LWIN, now)[1], (Out::Block, Some(KeyEvent::Start)));
    }

    #[test]
    fn win_s_and_a_and_digits() {
        let mut l = WinKeyLogic::new(all());
        let now = Instant::now();
        assert_eq!(l.feed(VK_LWIN, true, false, now).0, Out::Pass);
        assert_eq!(l.feed(VK_S, true, false, now), (Out::Block, Some(KeyEvent::Search), false));
        assert_eq!(l.feed(VK_S, true, false, now), (Out::Block, None, false)); // repetição
        assert_eq!(l.feed(VK_S, false, false, now).0, Out::Block);
        assert_eq!(l.feed(VK_LWIN, false, false, now), (Out::Block, None, true)); // máscara

        l.feed(VK_LWIN, true, false, now);
        assert_eq!(l.feed(VK_A, true, false, now).1, Some(KeyEvent::Controls));
        l.feed(VK_A, false, false, now);
        l.feed(VK_LWIN, false, false, now);

        l.feed(VK_LWIN, true, false, now);
        l.feed(0xA0, true, false, now); // Shift
        assert_eq!(l.feed(0x33, true, false, now).1, Some(KeyEvent::Slot(3, true)));
    }

    #[test]
    fn other_combos_pass_through() {
        let mut l = WinKeyLogic::new(all());
        let now = Instant::now();
        l.feed(VK_LWIN, true, false, now);
        assert_eq!(l.feed(0x45, true, false, now).0, Out::Pass); // Win + E
        l.feed(0x45, false, false, now);
        assert_eq!(l.feed(VK_LWIN, false, false, now), (Out::Pass, None, false));
        // Injetadas passam direto.
        assert_eq!(l.feed(VK_LWIN, true, true, now).0, Out::Pass);
    }

    #[test]
    fn triple_tap() {
        let mut l = WinKeyLogic::new(all());
        let t0 = Instant::now();
        assert_eq!(press(&mut l, VK_LWIN, t0)[1].1, Some(KeyEvent::Start));
        assert_eq!(press(&mut l, VK_LWIN, t0 + Duration::from_millis(200))[1].1, Some(KeyEvent::Start));
        assert_eq!(press(&mut l, VK_LWIN, t0 + Duration::from_millis(400))[1].1, Some(KeyEvent::Triple));
    }
}
