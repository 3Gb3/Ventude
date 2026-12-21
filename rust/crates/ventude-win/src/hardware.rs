//! Hardware: CPU, RAM, GPU (NVML da NVIDIA ou os contadores PDH do Gerenciador de Tarefas),
//! temperatura, disco, rede, ping, bateria e os processos que mais usam. Mesmas contas e textos do
//! `hardware.py`. O [`Sampler`] guarda o estado entre leituras (deltas) e roda fora da interface.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, MIB_IF_ROW2, MIB_IF_TABLE2};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{K32EnumProcesses, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ};
use windows::core::{HSTRING, PCSTR, PCWSTR, PWSTR};

pub const INTERVAL_MS: u64 = 1500;
pub const ALERT_INTERVAL_MS: u64 = 20_000;
/// 40 leituras de 1,5 s = 60 segundos.
pub const HISTORY: usize = 40;
const PING_EVERY: f64 = 3.0;
const PING_HOSTS: [[u8; 4]; 2] = [[1, 1, 1, 1], [8, 8, 8, 8]];
const ALERT_COOLDOWN: f64 = 10.0 * 60.0;
const TEMP_LIMIT: f64 = 85.0;
const RAM_LIMIT: f64 = 92.0;
const GB: f64 = 1024.0 * 1024.0 * 1024.0;
/// Sem o teto de 100% (a soma das engines da GPU pode passar).
const PDH_FMT_NOCAP100: u32 = 0x8000;

pub const METRICS: [(&str, &str); 8] = [
    ("cpu", "CPU"),
    ("gpu", "GPU"),
    ("gpu_temp", "Temperatura da GPU"),
    ("ram", "RAM"),
    ("net_down", "Download"),
    ("net_up", "Upload"),
    ("ping", "Ping"),
    ("battery", "Bateria"),
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub util: Option<f64>,
    /// Bytes.
    pub vram_used: Option<f64>,
    pub vram_total: Option<f64>,
    /// °C.
    pub temp: Option<f64>,
    /// W.
    pub power: Option<f64>,
    /// "nvml", "pdh" ou "".
    pub source: &'static str,
}

impl Gpu {
    pub fn vram_pct(&self) -> Option<f64> {
        let (used, total) = (self.vram_used?, self.vram_total.filter(|t| *t > 0.0)?);
        Some((used / total * 100.0).clamp(0.0, 100.0))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
    pub plugged: bool,
    pub minutes_left: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub at: f64,
    pub cpu: Option<f64>,
    pub cores: usize,
    pub cpu_temp: Option<f64>,
    pub gpu: Gpu,
    pub ram_used: f64,
    pub ram_total: f64,
    /// Bytes por segundo.
    pub net_down: Option<f64>,
    pub net_up: Option<f64>,
    /// ms.
    pub ping: Option<f64>,
    pub disk_path: String,
    pub disk_used: f64,
    pub disk_total: f64,
    pub battery: Option<Battery>,
    pub top_cpu: Vec<(String, f64)>,
    pub top_ram: Vec<(String, f64)>,
}

impl Snapshot {
    pub fn ram_pct(&self) -> Option<f64> {
        (self.ram_total > 0.0).then(|| self.ram_used / self.ram_total * 100.0)
    }

    pub fn disk_pct(&self) -> Option<f64> {
        (self.disk_total > 0.0).then(|| self.disk_used / self.disk_total * 100.0)
    }

    /// Número da métrica para o histórico e os avisos.
    pub fn value(&self, metric: &str) -> Option<f64> {
        match metric {
            "cpu" => self.cpu,
            "gpu" => self.gpu.util,
            "gpu_temp" => self.gpu.temp,
            "ram" => self.ram_pct(),
            "net_down" => self.net_down,
            "net_up" => self.net_up,
            "ping" => self.ping,
            "battery" => self.battery.as_ref().map(|b| b.percent as f64),
            _ => None,
        }
    }

    /// Leitura leve (só GPU e temperatura, para os avisos com a ilha fechada).
    pub fn is_light(&self) -> bool {
        self.cpu.is_none() && self.disk_total == 0.0
    }
}

// ---------- formatação (pt-BR) ----------

/// Bytes por segundo em KB/s ou MB/s: "820 KB/s", "12,4 MB/s".
pub fn fmt_rate(value: Option<f64>) -> String {
    match value {
        None => "—".into(),
        Some(v) if v >= 1024.0 * 1000.0 => format!("{:.1} MB/s", v / (1024.0 * 1024.0)).replace('.', ","),
        Some(v) => format!("{:.0} KB/s", v / 1024.0),
    }
}

pub fn fmt_gb(value: Option<f64>, digits: usize) -> String {
    value.map(|v| format!("{:.*} GB", digits, v / GB).replace('.', ",")).unwrap_or_else(|| "—".into())
}

pub fn fmt_temp(value: Option<f64>) -> String {
    value.map(|v| format!("{v:.0}°")).unwrap_or_else(|| "—".into())
}

fn metric_label(metric: &str) -> &str {
    METRICS.iter().find(|(k, _)| *k == metric).map(|(_, l)| *l).unwrap_or(metric)
}

/// Texto curto de uma métrica fixada na pílula ("CPU 22%", "↓ 12,4 MB/s", "18 ms").
pub fn pin_text(metric: &str, snap: Option<&Snapshot>) -> String {
    let Some(snap) = snap else {
        return match metric {
            "net_down" => "↓ —".into(),
            "net_up" => "↑ —".into(),
            "ping" => "— ms".into(),
            "gpu_temp" => "—°".into(),
            _ => format!("{} —", metric_label(metric).split_whitespace().next().unwrap_or("").chars().take(3).collect::<String>().to_uppercase()),
        };
    };
    let pct = |label: &str, v: Option<f64>| v.map(|v| format!("{label} {v:.0}%")).unwrap_or_else(|| format!("{label} —"));
    match metric {
        "cpu" => pct("CPU", snap.cpu),
        "gpu" => pct("GPU", snap.gpu.util),
        "gpu_temp" => fmt_temp(snap.gpu.temp),
        "ram" => pct("RAM", snap.ram_pct()),
        "net_down" => format!("↓ {}", fmt_rate(snap.net_down)),
        "net_up" => format!("↑ {}", fmt_rate(snap.net_up)),
        "ping" => snap.ping.map(|p| format!("{p:.0} ms")).unwrap_or_else(|| "— ms".into()),
        "battery" => match &snap.battery {
            None => "BAT —".into(),
            Some(b) => format!("BAT {}%{}", b.percent, if b.charging { " ⚡" } else { "" }),
        },
        _ => String::new(),
    }
}

fn template(metric: &str) -> &'static str {
    match metric {
        "cpu" => "CPU 100%",
        "gpu" => "GPU 100%",
        "gpu_temp" => "100°",
        "ram" => "RAM 100%",
        "net_down" => "↓ 99,9 MB/s",
        "net_up" => "↑ 99,9 MB/s",
        "ping" => "999 ms",
        "battery" => "BAT 100% ⚡",
        _ => "",
    }
}

/// Pedaços do chip da pílula. GPU e temperatura da GPU fixadas juntas viram "GPU 75% · 64°".
pub fn pill_parts(metrics: &[String], snap: Option<&Snapshot>, as_template: bool) -> Vec<String> {
    let shown: Vec<&str> = metrics.iter().map(String::as_str).filter(|m| METRICS.iter().any(|(k, _)| k == m)).collect();
    let text = |m: &str| if as_template { template(m).to_string() } else { pin_text(m, snap) };
    let mut parts = Vec::new();
    for metric in &shown {
        let mut t = text(metric);
        if *metric == "gpu_temp" {
            if shown.contains(&"gpu") {
                continue; // entra junto com a GPU
            }
            t = format!("GPU {t}");
        }
        if *metric == "gpu" && shown.contains(&"gpu_temp") {
            t = format!("{t} · {}", text("gpu_temp"));
        }
        parts.push(t);
    }
    parts
}

// ---------- contas puras ----------

/// (ocioso, kernel, usuário) em 100 ns. O tempo de kernel já inclui o ocioso.
pub fn cpu_percent(prev: Option<(u64, u64, u64)>, cur: Option<(u64, u64, u64)>) -> Option<f64> {
    let (p, c) = (prev?, cur?);
    let idle = c.0 as f64 - p.0 as f64;
    let total = (c.1 as f64 - p.1 as f64) + (c.2 as f64 - p.2 as f64);
    (total > 0.0).then(|| ((1.0 - idle / total) * 100.0).clamp(0.0, 100.0))
}

pub fn rate(prev: Option<f64>, cur: f64, seconds: f64) -> Option<f64> {
    let prev = prev?;
    (seconds > 0.0 && cur >= prev).then(|| (cur - prev) / seconds)
}

pub fn top(items: &HashMap<String, f64>, count: usize, minimum: f64) -> Vec<(String, f64)> {
    let mut ranked: Vec<(String, f64)> = items.iter().filter(|(_, v)| **v > minimum).map(|(k, v)| (k.clone(), *v)).collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    ranked.truncate(count);
    ranked
}

/// Soma o uso 3D por GPU (instâncias "pid_X_luid_..._engtype_3D") e fica com a mais usada.
pub fn gpu_utilization(instances: &HashMap<String, f64>) -> Option<f64> {
    if instances.is_empty() {
        return None;
    }
    let mut per_gpu: HashMap<String, f64> = HashMap::new();
    for (name, value) in instances {
        let lower = name.to_lowercase();
        let key = lower
            .find("luid_0x")
            .and_then(|at| {
                let rest = &lower[at + 5..];
                let parts: Vec<&str> = rest.splitn(3, '_').collect();
                (parts.len() >= 2 && parts[0].starts_with("0x") && parts[1].starts_with("0x")).then(|| format!("{}_{}", parts[0], parts[1]))
            })
            .unwrap_or_else(|| "?".into());
        *per_gpu.entry(key).or_default() += value.max(0.0);
    }
    per_gpu.values().copied().fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v)))).map(|v| v.clamp(0.0, 100.0))
}

/// Zonas térmicas do ACPI vêm em Kelvin; ignora o valor fixo de muitas placas (27,85 °C).
pub fn thermal_celsius(kelvins: &[f64]) -> Option<f64> {
    kelvins.iter().filter(|k| **k > 0.0).map(|k| k - 273.15).filter(|v| *v > 30.0 && *v < 115.0).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
}

// ---------- leituras do Windows ----------

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

pub fn system_times() -> Option<(u64, u64, u64)> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
    Some((ft(idle), ft(kernel), ft(user)))
}

/// (usada, total) em bytes.
pub fn memory() -> (f64, f64) {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
        return (0.0, 0.0);
    }
    let total = status.ullTotalPhys as f64;
    (total - status.ullAvailPhys as f64, total)
}

/// (pid, caminho do .exe, tempo de CPU em 100 ns, memória em uso) dos processos que dá para abrir.
pub fn processes() -> Vec<(u32, String, u64, u64)> {
    let mut pids = vec![0u32; 4096];
    let mut needed = 0u32;
    if !unsafe { K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut needed) }.as_bool() {
        return Vec::new();
    }
    let own = std::process::id();
    let mut out = Vec::new();
    for &pid in &pids[..(needed / 4) as usize] {
        if matches!(pid, 0 | 4) || pid == own {
            continue;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid).or_else(|_| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid));
            let Ok(handle) = handle else { continue };
            let path = crate::process::image_path(pid);
            if !path.is_empty() {
                let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                let cpu = if GetProcessTimes(handle, &mut c, &mut e, &mut k, &mut u).is_ok() { ft(k) + ft(u) } else { 0 };
                let mut counters = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
                let mem = if K32GetProcessMemoryInfo(handle, &mut counters, counters.cb).as_bool() { counters.WorkingSetSize as u64 } else { 0 };
                out.push((pid, path, cpu, mem));
            }
            let _ = CloseHandle(handle);
        }
    }
    out
}

fn interfaces<T>(f: impl Fn(&[MIB_IF_ROW2]) -> T) -> Option<T> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    unsafe {
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let out = f(rows);
        FreeMibTable(table as *const _);
        Some(out)
    }
}

/// Placa física, sem filtro, ligada.
fn physical_up(row: &MIB_IF_ROW2) -> bool {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    flags & 0x1 != 0 && flags & 0x2 == 0 && row.OperStatus.0 == 1
}

/// Bytes recebidos e enviados nas placas físicas ativas (sem loopback, filtros nem VPN).
pub fn network_totals() -> Option<(u64, u64)> {
    interfaces(|rows| rows.iter().filter(|r| physical_up(r) && r.Type != 24).fold((0, 0), |(rx, tx), r| (rx + r.InOctets, tx + r.OutOctets)))
}

/// "wifi", "ethernet" ou "" (sem rede), pela placa física conectada.
pub fn network_kind() -> &'static str {
    let kinds = interfaces(|rows| rows.iter().filter(|r| physical_up(r) && r.MediaConnectState.0 == 1).map(|r| r.Type).collect::<Vec<_>>()).unwrap_or_default();
    if kinds.contains(&6) {
        "ethernet"
    } else if kinds.contains(&71) {
        "wifi"
    } else {
        ""
    }
}

/// Ida e volta em ms por ICMP (sem administrador).
pub fn ping(host: [u8; 4], timeout_ms: u32) -> Option<f64> {
    unsafe {
        let handle = IcmpCreateFile().ok()?;
        let payload = b"ventude-ping";
        let mut reply = vec![0u8; size_of::<ICMP_ECHO_REPLY>() + payload.len() + 8];
        let count = IcmpSendEcho(handle, u32::from_le_bytes(host), payload.as_ptr().cast(), payload.len() as u16, None, reply.as_mut_ptr().cast(), reply.len() as u32, timeout_ms);
        let _ = IcmpCloseHandle(handle);
        if count == 0 {
            return None;
        }
        let echo = &*(reply.as_ptr() as *const ICMP_ECHO_REPLY);
        (echo.Status == 0).then_some(echo.RoundTripTime as f64)
    }
}

pub fn battery() -> Option<Battery> {
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut status).ok()? };
    if status.BatteryFlag & 128 != 0 || status.BatteryFlag == 255 || status.BatteryLifePercent > 100 {
        return None; // PC sem bateria
    }
    let seconds = status.BatteryLifeTime;
    Some(Battery {
        percent: status.BatteryLifePercent,
        charging: status.BatteryFlag & 8 != 0,
        plugged: status.ACLineStatus == 1,
        minutes_left: (seconds != u32::MAX && seconds != 0).then_some(seconds / 60),
    })
}

/// (caminho, usado, total) do disco do sistema.
pub fn disk(path: Option<&str>) -> (String, f64, f64) {
    let path = path.map(str::to_string).unwrap_or_else(|| format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())));
    let (mut free, mut total) = (0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(&HSTRING::from(path.as_str()), None, Some(&mut total), Some(&mut free)) }.is_err() {
        return (path, 0.0, 0.0);
    }
    (path, (total - free) as f64, total as f64)
}

/// IP desta máquina na rede local (não envia nada: só pergunta a rota ao sistema).
pub fn local_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("8.8.8.8:80").and_then(|_| s.local_addr())).map(|a| a.ip().to_string()).unwrap_or_default()
}

/// GPU NVIDIA pela biblioteca do próprio driver (nvml.dll).
struct Nvml {
    name: String,
    device: *mut core::ffi::c_void,
    util: unsafe extern "C" fn(*mut core::ffi::c_void, *mut [u32; 2]) -> i32,
    memory: unsafe extern "C" fn(*mut core::ffi::c_void, *mut [u64; 3]) -> i32,
    temperature: unsafe extern "C" fn(*mut core::ffi::c_void, i32, *mut u32) -> i32,
    power: unsafe extern "C" fn(*mut core::ffi::c_void, *mut u32) -> i32,
}

// O handle do NVML pode ser usado de qualquer thread.
unsafe impl Send for Nvml {}

impl Nvml {
    fn load() -> Option<Self> {
        let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let program_files = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        for candidate in [format!(r"{windir}\System32\nvml.dll"), format!(r"{program_files}\NVIDIA Corporation\NVSMI\nvml.dll")] {
            if !std::path::Path::new(&candidate).exists() {
                continue;
            }
            unsafe {
                let Ok(lib) = LoadLibraryW(&HSTRING::from(candidate.as_str())) else { continue };
                let sym = |name: &[u8]| GetProcAddress(lib, PCSTR(name.as_ptr()));
                let (Some(init), Some(by_index), Some(get_name), Some(util), Some(memory), Some(temperature), Some(power)) = (
                    sym(b"nvmlInit_v2\0"),
                    sym(b"nvmlDeviceGetHandleByIndex_v2\0"),
                    sym(b"nvmlDeviceGetName\0"),
                    sym(b"nvmlDeviceGetUtilizationRates\0"),
                    sym(b"nvmlDeviceGetMemoryInfo\0"),
                    sym(b"nvmlDeviceGetTemperature\0"),
                    sym(b"nvmlDeviceGetPowerUsage\0"),
                ) else {
                    continue;
                };
                let init: unsafe extern "C" fn() -> i32 = std::mem::transmute(init);
                let by_index: unsafe extern "C" fn(u32, *mut *mut core::ffi::c_void) -> i32 = std::mem::transmute(by_index);
                let get_name: unsafe extern "C" fn(*mut core::ffi::c_void, *mut u8, u32) -> i32 = std::mem::transmute(get_name);
                if init() != 0 {
                    continue;
                }
                let mut device = std::ptr::null_mut();
                if by_index(0, &mut device) != 0 {
                    continue;
                }
                let mut name = [0u8; 96];
                let name = if get_name(device, name.as_mut_ptr(), 96) == 0 {
                    String::from_utf8_lossy(&name[..name.iter().position(|b| *b == 0).unwrap_or(96)]).to_string()
                } else {
                    String::new()
                };
                let util: unsafe extern "C" fn(*mut core::ffi::c_void, *mut [u32; 2]) -> i32 = std::mem::transmute(util);
                let memory: unsafe extern "C" fn(*mut core::ffi::c_void, *mut [u64; 3]) -> i32 = std::mem::transmute(memory);
                let temperature: unsafe extern "C" fn(*mut core::ffi::c_void, i32, *mut u32) -> i32 = std::mem::transmute(temperature);
                let power: unsafe extern "C" fn(*mut core::ffi::c_void, *mut u32) -> i32 = std::mem::transmute(power);
                return Some(Self { name, device, util, memory, temperature, power });
            }
        }
        None
    }

    fn read(&self) -> Gpu {
        let mut gpu = Gpu { name: if self.name.is_empty() { "NVIDIA".into() } else { self.name.clone() }, source: "nvml", ..Default::default() };
        unsafe {
            let mut util = [0u32; 2];
            if (self.util)(self.device, &mut util) == 0 {
                gpu.util = Some(util[0] as f64);
            }
            let mut mem = [0u64; 3];
            if (self.memory)(self.device, &mut mem) == 0 {
                gpu.vram_used = Some(mem[2] as f64);
                gpu.vram_total = Some(mem[0] as f64);
            }
            let mut temp = 0u32;
            if (self.temperature)(self.device, 0, &mut temp) == 0 {
                gpu.temp = Some(temp as f64);
            }
            let mut power = 0u32;
            if (self.power)(self.device, &mut power) == 0 {
                gpu.power = Some(power as f64 / 1000.0);
            }
        }
        gpu
    }
}

/// Consulta PDH (os mesmos contadores do Gerenciador de Tarefas), com nomes em inglês.
struct Pdh {
    query: PDH_HQUERY,
    counters: Vec<(&'static str, PDH_HCOUNTER)>,
}

unsafe impl Send for Pdh {}

impl Pdh {
    fn open(counters: &[(&'static str, &str)]) -> Self {
        let mut query = PDH_HQUERY::default();
        let mut pdh = Self { query, counters: Vec::new() };
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return pdh;
            }
            pdh.query = query;
            for (name, path) in counters {
                let mut handle = PDH_HCOUNTER::default();
                if PdhAddEnglishCounterW(query, &HSTRING::from(*path), 0, &mut handle) == 0 {
                    pdh.counters.push((name, handle));
                }
            }
            if !pdh.counters.is_empty() {
                PdhCollectQueryData(query); // contadores de taxa precisam de duas leituras
            }
        }
        pdh
    }

    fn collect(&self) -> HashMap<&'static str, HashMap<String, f64>> {
        let mut out = HashMap::new();
        if self.counters.is_empty() || unsafe { PdhCollectQueryData(self.query) } != 0 {
            return out;
        }
        for (name, handle) in &self.counters {
            let (mut size, mut count) = (0u32, 0u32);
            let format = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
            unsafe {
                if PdhGetFormattedCounterArrayW(*handle, format, &mut size, &mut count, None) != PDH_MORE_DATA || size == 0 {
                    continue;
                }
                let items = (size as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
                let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = vec![Default::default(); items];
                if PdhGetFormattedCounterArrayW(*handle, format, &mut size, &mut count, Some(buf.as_mut_ptr())) != 0 {
                    continue;
                }
                let values = buf[..count as usize]
                    .iter()
                    .filter(|i| i.FmtValue.CStatus <= 1)
                    .map(|i| (if i.szName.is_null() { String::new() } else { i.szName.to_string().unwrap_or_default() }, i.FmtValue.Anonymous.doubleValue))
                    .collect();
                out.insert(*name, values);
            }
        }
        out
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            unsafe { PdhCloseQuery(self.query) };
        }
    }
}

/// Nome e VRAM total da placa de vídeo com mais memória (registro do driver de vídeo).
pub fn adapter_info() -> (String, Option<f64>) {
    let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut best: (String, Option<f64>) = (String::new(), None);
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(base), None, KEY_READ, &mut root).is_err() {
            return best;
        }
        for index in 0..32 {
            let mut name = [0u16; 64];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(root, index, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            let sub = String::from_utf16_lossy(&name[..len as usize]);
            if !sub.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let key = format!(r"{base}\{sub}");
            let Some(desc) = crate::registry::string(HKEY_LOCAL_MACHINE, &key, "DriverDesc") else { continue };
            // qwMemorySize é REG_QWORD (placas com mais de 4 GB); MemorySize, 32 bits, é o reserva.
            let size = ["HardwareInformation.qwMemorySize", "HardwareInformation.MemorySize"].iter().find_map(|v| {
                crate::registry::qword(HKEY_LOCAL_MACHINE, &key, v)
                    .map(|q| q as f64)
                    .or_else(|| crate::registry::binary(HKEY_LOCAL_MACHINE, &key, v).map(|b| b.iter().rev().fold(0u64, |acc, x| (acc << 8) | *x as u64) as f64))
                    .or_else(|| crate::registry::dword(HKEY_LOCAL_MACHINE, &key, v).map(|d| d as f64))
            });
            match size {
                Some(s) if s > 0.0 && best.1.is_none_or(|b| s > b) => best = (desc, Some(s)),
                _ if best.0.is_empty() => best.0 = desc,
                _ => {}
            }
        }
        let _ = RegCloseKey(root);
    }
    best
}

/// Guarda o estado entre leituras (deltas de CPU, processos e rede). Uma leitura por vez.
pub struct Sampler {
    cores: usize,
    cpu: Option<(u64, u64, u64)>,
    procs: HashMap<u32, u64>,
    procs_at: Option<Instant>,
    net: Option<(u64, u64, Instant)>,
    nvml: Option<Option<Nvml>>,
    pdh: Option<Pdh>,
    adapter: Option<(String, Option<f64>)>,
    ping: (Option<Instant>, Option<f64>),
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        Self { cores, cpu: None, procs: HashMap::new(), procs_at: None, net: None, nvml: None, pdh: None, adapter: None, ping: (None, None) }
    }

    fn gpu_sources(&mut self) {
        if self.nvml.is_none() {
            self.nvml = Some(Nvml::load());
        }
        if self.pdh.is_none() {
            let mut counters = vec![("thermal", r"\Thermal Zone Information(*)\Temperature")];
            if self.nvml.as_ref().is_some_and(Option::is_none) {
                counters.push(("engine", r"\GPU Engine(*engtype_3D)\Utilization Percentage"));
                counters.push(("vram", r"\GPU Adapter Memory(*)\Dedicated Usage"));
            }
            self.pdh = Some(Pdh::open(&counters));
        }
    }

    pub fn sample(&mut self, detail: bool, network: bool, light: bool) -> Snapshot {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let mut snap = Snapshot { at: now, cores: self.cores, ..Default::default() };
        (snap.ram_used, snap.ram_total) = memory();
        self.gpu_sources();
        let pdh = self.pdh.as_ref().map(Pdh::collect).unwrap_or_default();
        let thermal: Vec<f64> = pdh.get("thermal").map(|m| m.values().copied().collect()).unwrap_or_default();
        snap.cpu_temp = thermal_celsius(&thermal);
        if let Some(Some(nvml)) = &self.nvml {
            snap.gpu = nvml.read();
        } else {
            let (name, total) = self.adapter.get_or_insert_with(adapter_info).clone();
            let vram = pdh.get("vram");
            snap.gpu = Gpu {
                name,
                util: pdh.get("engine").and_then(gpu_utilization),
                vram_used: vram.and_then(|v| v.values().copied().fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))),
                vram_total: total,
                source: if pdh.contains_key("engine") { "pdh" } else { "" },
                ..Default::default()
            };
        }
        if light {
            return snap;
        }
        let cur = system_times();
        snap.cpu = cpu_percent(self.cpu, cur);
        self.cpu = cur;
        (snap.disk_path, snap.disk_used, snap.disk_total) = disk(None);
        snap.battery = battery();
        if network {
            self.read_network(&mut snap);
        }
        if detail {
            self.read_processes(&mut snap);
        }
        snap
    }

    fn read_network(&mut self, snap: &mut Snapshot) {
        let now = Instant::now();
        if let Some((rx, tx)) = network_totals() {
            if let Some((prx, ptx, at)) = self.net {
                let seconds = now.duration_since(at).as_secs_f64();
                snap.net_down = rate(Some(prx as f64), rx as f64, seconds);
                snap.net_up = rate(Some(ptx as f64), tx as f64, seconds);
            }
            self.net = Some((rx, tx, now));
        }
        if self.ping.0.is_none_or(|last| now.duration_since(last).as_secs_f64() >= PING_EVERY) {
            let value = PING_HOSTS.iter().find_map(|h| ping(*h, 1000));
            self.ping = (Some(now), value);
        }
        snap.ping = self.ping.1;
    }

    fn read_processes(&mut self, snap: &mut Snapshot) {
        let now = Instant::now();
        let rows = processes();
        let seconds = self.procs_at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        let mut cpu_by: HashMap<String, f64> = HashMap::new();
        let mut mem_by: HashMap<String, f64> = HashMap::new();
        let mut paths: HashMap<String, String> = HashMap::new();
        let mut current = HashMap::new();
        for (pid, path, cpu, mem) in rows {
            let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            paths.entry(name.clone()).or_insert(path);
            current.insert(pid, cpu);
            *mem_by.entry(name.clone()).or_default() += mem as f64;
            if seconds > 0.0
                && let Some(before) = self.procs.get(&pid).filter(|b| cpu >= **b)
            {
                let share = (cpu - before) as f64 / (seconds * 1e7 * self.cores as f64) * 100.0;
                *cpu_by.entry(name).or_default() += share;
            }
        }
        self.procs = current;
        self.procs_at = Some(now);
        let display = |n: &str| {
            let path = paths.get(n).map(String::as_str).unwrap_or(n);
            let name = crate::process::app_name(path);
            if name.is_empty() { n.to_string() } else { name }
        };
        snap.top_cpu = top(&cpu_by, 3, 0.05).into_iter().map(|(n, v)| (display(&n), v.min(100.0))).collect();
        snap.top_ram = top(&mem_by, 3, 0.0).into_iter().map(|(n, v)| (display(&n), v)).collect();
    }
}

/// Histórico curto (gráficos) e avisos de temperatura/RAM.
#[derive(Default)]
pub struct Monitor {
    pub last: Option<Snapshot>,
    pub history: HashMap<&'static str, VecDeque<f64>>,
    alerted: HashMap<&'static str, f64>,
}

impl Monitor {
    /// Guarda a leitura; devolve os avisos a mostrar (tipo, título, texto).
    pub fn push(&mut self, snap: Snapshot, alerts_on: bool, now: f64) -> Vec<(&'static str, &'static str, String)> {
        let alerts = if alerts_on { self.check_alerts(&snap, now) } else { Vec::new() };
        if !snap.is_light() {
            for (metric, _) in METRICS {
                if let Some(v) = snap.value(metric) {
                    let h = self.history.entry(metric).or_default();
                    if h.len() == HISTORY {
                        h.pop_front();
                    }
                    h.push_back(v);
                }
            }
            self.last = Some(snap);
        }
        alerts
    }

    /// GPU/CPU acima de 85 °C e RAM acima de 92% (no máximo uma vez a cada 10 min).
    pub fn check_alerts(&mut self, snap: &Snapshot, now: f64) -> Vec<(&'static str, &'static str, String)> {
        let checks: [(&'static str, Option<f64>, f64, &'static str, &str); 3] = [
            ("gpu_temp", snap.gpu.temp, TEMP_LIMIT, "GPU muito quente", "°C na placa de vídeo"),
            ("cpu_temp", snap.cpu_temp, TEMP_LIMIT, "Processador muito quente", "°C no processador"),
            ("ram", snap.ram_pct(), RAM_LIMIT, "Memória quase cheia", "% da RAM em uso"),
        ];
        let mut fired = Vec::new();
        for (kind, value, limit, title, unit) in checks {
            let Some(value) = value.filter(|v| *v > limit) else { continue };
            if now - self.alerted.get(kind).copied().unwrap_or(0.0) < ALERT_COOLDOWN {
                continue;
            }
            self.alerted.insert(kind, now);
            let text = if kind == "ram" { format!("{value:.0}{unit}") } else { format!("{value:.0} {unit}") };
            fired.push((kind, title, text));
        }
        fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math() {
        assert_eq!(cpu_percent(Some((100, 1000, 500)), Some((150, 1100, 600))), Some(75.0));
        assert_eq!(cpu_percent(None, Some((1, 2, 3))), None);
        assert_eq!(rate(Some(100.0), 300.0, 2.0), Some(100.0));
        assert_eq!(rate(Some(300.0), 100.0, 2.0), None); // contador zerou
        let engines: HashMap<String, f64> = [
            ("pid_1_luid_0x0000_0x0001_phys_0_eng_0_engtype_3D".to_string(), 30.0),
            ("pid_2_luid_0x0000_0x0001_phys_0_eng_0_engtype_3D".to_string(), 25.0),
            ("pid_3_luid_0x0000_0x0002_phys_0_eng_0_engtype_3D".to_string(), 40.0),
        ]
        .into();
        assert_eq!(gpu_utilization(&engines), Some(55.0));
        assert_eq!(thermal_celsius(&[300.0, 340.0, 0.0]), Some(340.0 - 273.15));
        assert_eq!(thermal_celsius(&[301.0]), None); // 27,85 °C fixo de muitas placas
        let mem: HashMap<String, f64> = [("a".into(), 1.0), ("b".into(), 3.0), ("c".into(), 2.0), ("d".into(), 0.0)].into();
        assert_eq!(top(&mem, 2, 0.0), vec![("b".to_string(), 3.0), ("c".to_string(), 2.0)]);
    }

    #[test]
    fn texts() {
        assert_eq!(fmt_rate(Some(820.0 * 1024.0)), "820 KB/s");
        assert_eq!(fmt_rate(Some(12.4 * 1024.0 * 1024.0)), "12,4 MB/s");
        assert_eq!(fmt_gb(Some(8.0 * GB), 1), "8,0 GB");
        let snap = Snapshot { cpu: Some(22.4), gpu: Gpu { util: Some(75.0), temp: Some(64.0), ..Default::default() }, ram_used: 8.0, ram_total: 16.0, ping: Some(18.2), ..Default::default() };
        assert_eq!(pin_text("cpu", Some(&snap)), "CPU 22%");
        assert_eq!(pin_text("ram", Some(&snap)), "RAM 50%");
        assert_eq!(pin_text("ping", Some(&snap)), "18 ms");
        assert_eq!(pin_text("battery", Some(&snap)), "BAT —");
        assert_eq!(pin_text("cpu", None), "CPU —");
        assert_eq!(pin_text("net_down", None), "↓ —");
        let metrics: Vec<String> = ["cpu", "gpu", "gpu_temp"].iter().map(|s| s.to_string()).collect();
        assert_eq!(pill_parts(&metrics, Some(&snap), false), vec!["CPU 22%", "GPU 75% · 64°"]);
        assert_eq!(pill_parts(&["gpu_temp".to_string()], Some(&snap), false), vec!["GPU 64°"]);
        assert_eq!(pill_parts(&metrics, None, true), vec!["CPU 100%", "GPU 100% · 100°"]);
    }

    #[test]
    fn alerts_once_every_ten_minutes() {
        let mut m = Monitor::default();
        let hot = Snapshot { gpu: Gpu { temp: Some(90.0), ..Default::default() }, ram_used: 95.0, ram_total: 100.0, cpu: Some(1.0), ..Default::default() };
        let fired = m.push(hot.clone(), true, 1000.0);
        assert_eq!(fired.iter().map(|f| f.0).collect::<Vec<_>>(), vec!["gpu_temp", "ram"]);
        assert_eq!(fired[0].2, "90 °C na placa de vídeo");
        assert_eq!(fired[1].2, "95% da RAM em uso");
        assert!(m.push(hot.clone(), true, 1300.0).is_empty());
        assert_eq!(m.push(hot, true, 1000.0 + 601.0).len(), 2);
        assert_eq!(m.history["gpu_temp"].len(), 3);
    }
}
