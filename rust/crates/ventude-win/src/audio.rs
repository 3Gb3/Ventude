//! Áudio do Windows pelo Core Audio: saídas e entradas, dispositivo padrão, volume e mudo do
//! master e do microfone, e o mixer por app (agrupado pelo .exe). Mesmas regras do `audio.py`.
//!
//! As funções de [`CoreAudio`] precisam do COM iniciado na thread; [`Audio`] cuida disso numa
//! thread própria e junta comandos seguidos (arrastar um slider aplica só o último valor).

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, EDataFlow, IAudioSessionControl2, IAudioSessionManager2,
    IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ};
use windows::core::{GUID, Interface, PCWSTR, PWSTR};

use policy::IPolicyConfig;

/// 2% por "dente" da roda do mouse, como as teclas de volume.
pub const STEP: f32 = 0.02;

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// "render" ou "capture".
    pub flow: &'static str,
    pub default: bool,
}

impl Device {
    pub fn kind(&self) -> &'static str {
        device_kind(&self.name, self.flow)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppSession {
    /// Caminho do .exe em minúsculas, "system" ou "pid:N".
    pub key: String,
    pub name: String,
    pub path: String,
    pub pids: Vec<u32>,
    pub level: f32,
    pub muted: bool,
    pub active: bool,
    pub system: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioState {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub master: Option<f32>,
    pub master_muted: bool,
    pub mic: Option<f32>,
    pub mic_muted: bool,
    pub sessions: Vec<AppSession>,
}

impl AudioState {
    pub fn default_output(&self) -> Option<&Device> {
        self.outputs.iter().find(|d| d.default)
    }

    pub fn default_input(&self) -> Option<&Device> {
        self.inputs.iter().find(|d| d.default)
    }
}

/// Ícone do dispositivo pelo nome: speaker | headphones | hdmi | bluetooth | mic.
pub fn device_kind(name: &str, flow: &str) -> &'static str {
    if flow == "capture" {
        return "mic";
    }
    let lowered = name.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| lowered.contains(w));
    if any(&["headphone", "headset", "fone", "airpods", "buds", "earphone", "auricular"]) {
        "headphones"
    } else if any(&["hdmi", "displayport", "display audio", "monitor", " tv", "high definition audio"]) {
        "hdmi"
    } else if any(&["bluetooth", "hands-free", "handsfree", "a2dp"]) {
        "bluetooth"
    } else {
        "speaker"
    }
}

pub fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "headphones" => "headphones",
        "hdmi" => "monitor",
        "bluetooth" => "bluetooth",
        "mic" => "mic",
        _ => "volume",
    }
}

/// "Alto-falantes (Realtek(R) Audio)" → "Alto-falantes · Realtek(R) Audio".
pub fn short_device_name(name: &str) -> String {
    match name.split_once(" (") {
        Some((head, tail)) if name.ends_with(')') => format!("{head} · {}", &tail[..tail.len() - 1]),
        _ => name.to_string(),
    }
}

/// Uma sessão de áudio como o Windows dá (antes de agrupar).
#[derive(Debug, Clone, Default)]
pub struct RawSession {
    pub state: i32,
    pub display: String,
    pub pid: u32,
    pub system: bool,
    pub path: String,
    pub level: f32,
    pub muted: bool,
}

impl RawSession {
    fn key(&self) -> String {
        if self.system {
            "system".into()
        } else if !self.path.is_empty() {
            self.path.to_lowercase()
        } else {
            format!("pid:{}", self.pid)
        }
    }
}

/// Junta as sessões do mesmo .exe (ex.: várias abas do navegador) numa linha só.
pub fn group_sessions(raw: &[RawSession], app_name: impl Fn(&str) -> String) -> Vec<AppSession> {
    let mut groups: Vec<(AppSession, Vec<f32>, Vec<bool>)> = Vec::new();
    for item in raw.iter().filter(|r| r.state != AudioSessionStateExpired.0) {
        let key = item.key();
        let index = match groups.iter().position(|(g, _, _)| g.key == key) {
            Some(i) => i,
            None => {
                let name = if item.system {
                    "Sons do sistema".to_string()
                } else {
                    let n = app_name(&item.path);
                    if !n.is_empty() {
                        n
                    } else if !item.display.is_empty() {
                        item.display.clone()
                    } else {
                        "App".into()
                    }
                };
                let path = if item.system { String::new() } else { item.path.clone() };
                groups.push((AppSession { key, name, path, pids: Vec::new(), level: 0.0, muted: false, active: false, system: item.system }, Vec::new(), Vec::new()));
                groups.len() - 1
            }
        };
        let (group, levels, mutes) = &mut groups[index];
        if !group.pids.contains(&item.pid) {
            group.pids.push(item.pid);
        }
        levels.push(item.level);
        mutes.push(item.muted);
        group.active |= item.state == AudioSessionStateActive.0;
    }
    let mut out: Vec<AppSession> = groups
        .into_iter()
        .map(|(mut g, levels, mutes)| {
            g.level = levels.iter().copied().fold(0.0, f32::max);
            g.muted = mutes.iter().all(|m| *m);
            g
        })
        .collect();
    out.sort_by_key(|s| (s.system, !s.active, s.name.to_lowercase()));
    out
}

mod policy {
    #![allow(non_snake_case)]
    use windows::Win32::Media::Audio::ERole;
    use windows::core::{HRESULT, IUnknown, PCWSTR, interface};

    /// IPolicyConfig (não documentada, a mesma que o Painel de Som usa): só `SetDefaultEndpoint`.
    #[interface("F8679F50-850A-41CF-9C72-430F290290C8")]
    pub unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self) -> HRESULT;
        fn GetDeviceFormat(&self) -> HRESULT;
        fn ResetDeviceFormat(&self) -> HRESULT;
        fn SetDeviceFormat(&self) -> HRESULT;
        fn GetProcessingPeriod(&self) -> HRESULT;
        fn SetProcessingPeriod(&self) -> HRESULT;
        fn GetShareMode(&self) -> HRESULT;
        fn SetShareMode(&self) -> HRESULT;
        fn GetPropertyValue(&self) -> HRESULT;
        fn SetPropertyValue(&self) -> HRESULT;
        fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
    }

    pub fn set_default_endpoint(policy: &IPolicyConfig, id: PCWSTR, role: ERole) -> HRESULT {
        unsafe { policy.SetDefaultEndpoint(id, role) }
    }
}

const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);

fn take_wstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let text = unsafe { p.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    text
}

/// Acesso direto (precisa do COM iniciado na thread).
pub struct CoreAudio {
    enumerator: IMMDeviceEnumerator,
}

impl CoreAudio {
    pub fn new() -> windows::core::Result<Self> {
        let enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        Ok(Self { enumerator })
    }

    fn default(&self, flow: EDataFlow) -> Option<IMMDevice> {
        unsafe { self.enumerator.GetDefaultAudioEndpoint(flow, eMultimedia).ok() }
    }

    fn device_name(device: &IMMDevice) -> String {
        unsafe {
            let Ok(store) = device.OpenPropertyStore(STGM_READ) else { return String::new() };
            let Ok(mut value) = store.GetValue(&PKEY_Device_FriendlyName) else { return String::new() };
            let name = PropVariantToStringAlloc(&value).map(take_wstr).unwrap_or_default();
            let _ = PropVariantClear(&mut value);
            name
        }
    }

    pub fn devices(&self, flow: EDataFlow) -> Vec<Device> {
        let default_id = self.default(flow).and_then(|d| unsafe { d.GetId().ok() }).map(take_wstr).unwrap_or_default();
        let flow_name = if flow == eCapture { "capture" } else { "render" };
        let mut out = Vec::new();
        unsafe {
            let Ok(list) = self.enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return out };
            for i in 0..list.GetCount().unwrap_or(0) {
                let Ok(device) = list.Item(i) else { continue };
                let id = device.GetId().map(take_wstr).unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                let name = Self::device_name(&device);
                out.push(Device { default: id == default_id, id, name, flow: flow_name });
            }
        }
        out
    }

    fn endpoint(&self, flow: EDataFlow) -> Option<IAudioEndpointVolume> {
        let device = self.default(flow)?;
        unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok() }
    }

    pub fn endpoint_volume(&self, flow: EDataFlow) -> (Option<f32>, bool) {
        let Some(volume) = self.endpoint(flow) else { return (None, false) };
        unsafe {
            let level = volume.GetMasterVolumeLevelScalar().ok();
            let muted = volume.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            (level, muted)
        }
    }

    pub fn set_endpoint_volume(&self, flow: EDataFlow, level: Option<f32>, mute: Option<bool>) {
        let Some(volume) = self.endpoint(flow) else { return };
        unsafe {
            if let Some(level) = level {
                let _ = volume.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null());
            }
            if let Some(mute) = mute {
                let _ = volume.SetMute(mute, std::ptr::null());
            }
        }
    }

    /// Sobe ou desce o master; mexer no volume tira o mudo (como as teclas do Windows).
    pub fn step_master(&self, delta: f32) -> (Option<f32>, bool) {
        let (level, _) = self.endpoint_volume(eRender);
        let Some(level) = level else { return (None, false) };
        let new = (level + delta).clamp(0.0, 1.0);
        self.set_endpoint_volume(eRender, Some(new), Some(false));
        (Some(new), false)
    }

    pub fn toggle_mic_mute(&self) -> Option<bool> {
        let (level, muted) = self.endpoint_volume(eCapture);
        level?;
        self.set_endpoint_volume(eCapture, None, Some(!muted));
        Some(!muted)
    }

    fn each_session(&self, mut f: impl FnMut(&RawSession, &ISimpleAudioVolume)) {
        let Some(device) = self.default(eRender) else { return };
        unsafe {
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return };
            let Ok(sessions) = manager.GetSessionEnumerator() else { return };
            for i in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(i) else { continue };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
                let Ok(simple) = control.cast::<ISimpleAudioVolume>() else { continue };
                let mut display = control.GetDisplayName().map(take_wstr).unwrap_or_default();
                if display.starts_with('@') {
                    display.clear();
                }
                let pid = control2.GetProcessId().unwrap_or(0);
                let system = control2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK;
                let path = if pid != 0 && !system { crate::process::image_path(pid) } else { String::new() };
                let raw = RawSession {
                    state: control.GetState().map(|s| s.0).unwrap_or(0),
                    display,
                    pid,
                    system,
                    path,
                    level: simple.GetMasterVolume().unwrap_or(1.0),
                    muted: simple.GetMute().map(|b| b.as_bool()).unwrap_or(false),
                };
                f(&raw, &simple);
            }
        }
    }

    pub fn sessions(&self) -> Vec<AppSession> {
        let mut raw = Vec::new();
        self.each_session(|r, _| raw.push(r.clone()));
        group_sessions(&raw, crate::process::app_name)
    }

    pub fn set_session(&self, key: &str, level: Option<f32>, mute: Option<bool>) {
        self.each_session(|r, simple| {
            if r.key() != key {
                return;
            }
            unsafe {
                if let Some(level) = level {
                    let _ = simple.SetMasterVolume(level.clamp(0.0, 1.0), std::ptr::null());
                }
                if let Some(mute) = mute {
                    let _ = simple.SetMute(mute, std::ptr::null());
                }
            }
        });
    }

    /// Troca o dispositivo padrão nos três papéis (console, multimídia e comunicações).
    pub fn set_default(device_id: &str) -> windows::core::Result<()> {
        unsafe {
            let policy: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)?;
            let id = windows::core::HSTRING::from(device_id);
            for role in [eConsole, eMultimedia, eCommunications] {
                policy::set_default_endpoint(&policy, PCWSTR(id.as_ptr()), role).ok()?;
            }
        }
        Ok(())
    }

    pub fn read_state(&self, with_sessions: bool) -> AudioState {
        let (master, master_muted) = self.endpoint_volume(eRender);
        let (mic, mic_muted) = self.endpoint_volume(eCapture);
        AudioState {
            outputs: self.devices(eRender),
            inputs: self.devices(eCapture),
            master,
            master_muted,
            mic,
            mic_muted,
            sessions: if with_sessions { self.sessions() } else { Vec::new() },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Master(f32),
    MasterMute(bool),
    Mic(f32),
    MicMute(bool),
    Session(String, f32),
    SessionMute(String, bool),
    Default(String),
    Step(i32),
    ToggleMic,
    Refresh,
    /// Liga ou desliga a leitura periódica (painel de som aberto).
    Watch(bool),
}

enum Msg {
    Command(Command),
    Stop,
}

/// Recebe o estado novo sempre que algo muda (ou depois de cada comando).
pub type OnState = Box<dyn Fn(AudioState) + Send>;

/// Serviço de áudio numa thread própria ("ventude-audio").
pub struct Audio {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Audio {
    pub fn start(on_state: OnState) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new().name("ventude-audio".into()).spawn(move || run(rx, on_state)).ok();
        Self { tx, thread }
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Command(command));
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn same_kind(a: &Command, b: &Command) -> bool {
    match (a, b) {
        (Command::Session(x, _), Command::Session(y, _)) => x == y,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b) && !matches!(a, Command::Step(_)),
    }
}

/// Espera depois do último passo do arrasto (maior que a proteção da tela).
const SETTLE: Duration = Duration::from_millis(400);

fn is_drag(command: &Command) -> bool {
    matches!(command, Command::Master(_) | Command::Mic(_) | Command::Session(..))
}

fn run(rx: Receiver<Msg>, on_state: OnState) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let Ok(audio) = CoreAudio::new() else {
        log::info!("Core Audio indisponível");
        return;
    };
    let mut watching = false;
    let mut last: Option<AudioState> = None;
    // Arrastando um volume: aplica na hora e só relê quando parar (reler tudo a cada passo trava a barra).
    let mut settle: Option<Instant> = None;
    loop {
        let mut timeout = if watching { Duration::from_millis(1500) } else { Duration::from_secs(3600) };
        if let Some(at) = settle {
            timeout = at.saturating_duration_since(Instant::now());
        }
        let first = match rx.recv_timeout(timeout) {
            Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Msg::Command(c)) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
        };
        // Junta os comandos que chegaram juntos: do mesmo tipo, só o último vale.
        let mut batch: Vec<Command> = first.into_iter().collect();
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Stop => return,
                Msg::Command(c) => {
                    batch.retain(|old| !same_kind(old, &c));
                    batch.push(c);
                }
            }
        }
        for command in &batch {
            match command {
                Command::Master(v) => audio.set_endpoint_volume(eRender, Some(*v), Some(false)),
                Command::MasterMute(m) => audio.set_endpoint_volume(eRender, None, Some(*m)),
                Command::Mic(v) => audio.set_endpoint_volume(eCapture, Some(*v), None),
                Command::MicMute(m) => audio.set_endpoint_volume(eCapture, None, Some(*m)),
                Command::Session(k, v) => audio.set_session(k, Some(*v), Some(false)),
                Command::SessionMute(k, m) => audio.set_session(k, None, Some(*m)),
                Command::Default(id) => {
                    if let Err(e) = CoreAudio::set_default(id) {
                        log::warn!("Trocar o dispositivo padrão falhou: {e}");
                    }
                }
                Command::Step(n) => {
                    audio.step_master(*n as f32 * STEP);
                }
                Command::ToggleMic => {
                    audio.toggle_mic_mute();
                }
                Command::Refresh => last = None,
                Command::Watch(on) => watching = *on,
            }
        }
        if !watching && batch.iter().all(|c| matches!(c, Command::Watch(false))) {
            continue;
        }
        if !batch.is_empty() && batch.iter().all(is_drag) {
            settle = Some(Instant::now() + SETTLE);
            continue;
        }
        if settle.take().is_some() {
            last = None; // o app pode ter recusado o volume: manda o estado mesmo igual ao anterior
        }
        let state = audio.read_state(watching);
        if last.as_ref() != Some(&state) {
            last = Some(state.clone());
            on_state(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_names() {
        assert_eq!(device_kind("Fones de ouvido (WH-1000XM4)", "render"), "headphones");
        assert_eq!(device_kind("LG TV (NVIDIA High Definition Audio)", "render"), "hdmi");
        assert_eq!(device_kind("Alto-falantes (Realtek(R) Audio)", "render"), "speaker");
        assert_eq!(device_kind("Microfone", "capture"), "mic");
        assert_eq!(short_device_name("Alto-falantes (Realtek(R) Audio)"), "Alto-falantes · Realtek(R) Audio");
        assert_eq!(short_device_name("Sem parênteses"), "Sem parênteses");
    }

    #[test]
    fn groups_sessions_by_exe() {
        let raw = vec![
            RawSession { state: 1, pid: 10, path: r"C:\Chrome\chrome.exe".into(), level: 0.5, ..Default::default() },
            RawSession { state: 0, pid: 11, path: r"C:\Chrome\CHROME.exe".into(), level: 0.8, muted: true, ..Default::default() },
            RawSession { state: 0, pid: 0, system: true, level: 1.0, ..Default::default() },
            RawSession { state: 2, pid: 12, path: r"C:\Old\old.exe".into(), ..Default::default() },
            RawSession { state: 0, pid: 13, display: "Discord".into(), ..Default::default() },
        ];
        let groups = group_sessions(&raw, |p| if p.is_empty() { String::new() } else { "Chrome".into() });
        assert_eq!(groups.len(), 3);
        assert_eq!((groups[0].name.as_str(), groups[0].level, groups[0].muted, groups[0].active), ("Chrome", 0.8, false, true));
        assert_eq!(groups[0].pids, vec![10, 11]);
        assert_eq!((groups[1].name.as_str(), groups[1].key.as_str()), ("Discord", "pid:13"));
        assert!(groups[2].system && groups[2].name == "Sons do sistema");
    }

    #[test]
    fn merges_commands() {
        assert!(same_kind(&Command::Master(0.1), &Command::Master(0.5)));
        assert!(!same_kind(&Command::Session("a".into(), 0.1), &Command::Session("b".into(), 0.1)));
        assert!(!same_kind(&Command::Step(1), &Command::Step(1)));
    }
}

#[cfg(test)]
mod live {
    /// Só leitura, na máquina de verdade: `cargo test -p ventude-win live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn reads_this_pc() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let audio = super::CoreAudio::new().unwrap();
        let s = audio.read_state(true);
        println!("saídas {} entradas {} master {:?} mudo {} mic {:?}", s.outputs.len(), s.inputs.len(), s.master, s.master_muted, s.mic);
        println!("padrão: {:?}", s.default_output().map(|d| (d.name.clone(), d.kind())));
        println!("apps: {:?}", s.sessions.iter().map(|a| (a.name.clone(), a.level, a.active)).collect::<Vec<_>>());
        println!("luz noturna: {:?} · atualização pendente: {}", crate::nightlight::state(), crate::power::update_pending());
        let (tx, rx) = std::sync::mpsc::channel();
        let media = crate::media::Media::start("any", Box::new(move |s, art| {
            let _ = tx.send((s.map(|s| (s.title, s.status, s.duration_s as u32, s.source_app)), art.map(|a| a.len())));
        }));
        println!("mídia: {:?}", rx.recv_timeout(std::time::Duration::from_secs(5)));
        let mut sampler = crate::hardware::Sampler::new();
        let _ = sampler.sample(true, true, false);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let s = sampler.sample(true, true, false);
        println!("cpu {:?} ram {:?} gpu {:?} {:?} {:?}°C fonte {} rede ↓{} ping {:?} disco {:?} bateria {:?}", s.cpu.map(|v| v as i32), s.ram_pct().map(|v| v as i32), s.gpu.name, s.gpu.util, s.gpu.temp, s.gpu.source, crate::hardware::fmt_rate(s.net_down), s.ping, s.disk_pct().map(|v| v as i32), s.battery);
        let apps = crate::folders::apps_folder();
        println!("pasta Aplicativos: {} itens, ex.: {:?}", apps.len(), apps.iter().find(|(n, _)| n.contains("Explorador") || n.contains("Explorer")));
        let lnk = ventude_core::search::scan_apps(&ventude_core::search::start_menu_dirs());
        println!("atalhos do Iniciar: {}", lnk.len());
        println!("top cpu {:?} · rede {}", s.top_cpu.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(), crate::hardware::network_kind());
        drop(media);
    }
}
