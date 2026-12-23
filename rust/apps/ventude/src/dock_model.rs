//! Modelo da Doca, sem janela: agrupar janelas por app, casar com os fixados, dividir por monitor e
//! decidir quando a Doca recua. Porta de `ui/shell/items.py` e `dock_model.py`.

use std::collections::HashMap;

use ventude_core::store::Pin;
use ventude_win::taskbar::{Rect, WindowInfo};

/// Alturas (px lógicos): faixa do nome em cima, cápsula e a margem de baixo.
pub const LABEL_BAND: f32 = 48.0;
pub const DOCK_H: f32 = 46.0;
pub const BOTTOM_MARGIN: f32 = 10.0;
pub const WINDOW_H: f32 = LABEL_BAND + DOCK_H + BOTTOM_MARGIN;
/// Espaço reservado embaixo no modo "Sempre visível" (as janelas maximizadas param acima).
pub const RESERVE_H: f32 = 58.0;
pub const EDGE_PX: i32 = 4;

const GENERIC_WRAPPERS: [&str; 3] = ["update.exe", "launcher.exe", "bootstrap.exe"];
const HELPER_WORDS: [&str; 6] = ["helper", "host", "broker", "runtime", "renderer", "launcher"];
pub const EXPLORER: &str = r"C:\Windows\explorer.exe";
pub const OWN_EXPLORER: &str = "ventude-explorer.exe";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DockItem {
    pub key: String,
    pub label: String,
    /// app | uwp | folder | file | url | system
    pub kind: String,
    /// O que abrir quando não há janela (ou para abrir outra).
    pub target: String,
    pub pin_id: i64,
    pub exe: String,
    pub app_id: String,
    pub windows: Vec<WindowInfo>,
    /// Só tem janela em outro monitor (indicador vazado).
    pub other_monitor: bool,
}

impl DockItem {
    pub fn pinned(&self) -> bool {
        self.pin_id > 0
    }

    pub fn active(&self) -> bool {
        self.windows.iter().any(|w| w.foreground) && !self.other_monitor
    }

    pub fn launchable(&self) -> bool {
        !self.target.is_empty()
    }
}

/// Caminho normalizado para comparar (Windows não diferencia maiúsculas).
pub fn norm(path: &str) -> String {
    path.trim().replace('/', "\\").to_lowercase()
}

/// `...\WindowsApps\Claude_6.6395.0.0_x64__pzs8sxrjxfjjc\app\claude.exe` -> `Claude_pzs8sxrjxfjjc`.
pub fn package_family(exe: &str) -> String {
    let parts: Vec<&str> = exe.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    let Some(index) = parts.iter().position(|p| p.eq_ignore_ascii_case("windowsapps")) else { return String::new() };
    let Some(full) = parts.get(index + 1) else { return String::new() };
    let Some((_, publisher)) = full.rsplit_once("__") else { return String::new() };
    let name = full.split('_').next().unwrap_or_default();
    if name.is_empty() || publisher.is_empty() { String::new() } else { format!("{name}_{publisher}") }
}

/// Nome do app na Doca: "Steam Client WebHelper" vira o título da janela ("Steam").
pub fn friendly_label(exe_label: &str, title: &str) -> String {
    if exe_label.is_empty() {
        return title.to_string();
    }
    let lower = exe_label.to_lowercase();
    if !title.is_empty() && HELPER_WORDS.iter().any(|w| lower.contains(w)) {
        let last = title.rsplit(" - ").next().unwrap_or(title).trim();
        let short: String = last.chars().take(40).collect();
        return if short.is_empty() { exe_label.to_string() } else { short };
    }
    exe_label.to_string()
}

/// Família do pacote (minúsculas) -> AppID, dos apps da Loja.
pub fn store_families<'a>(apps: impl IntoIterator<Item = (&'a str, &'a str)>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (kind, path) in apps {
        if kind == "uwp"
            && let Some((family, _)) = path.split_once('!')
        {
            out.entry(family.to_lowercase()).or_insert_with(|| path.to_string());
        }
    }
    out
}

fn basename(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase()
}

/// (.exe normalizado, AppID) do que o fixado abre, para casar com as janelas abertas.
pub fn pin_identity(kind: &str, target: &str, resolve: &dyn Fn(&str) -> Option<String>) -> (String, String) {
    match kind {
        "uwp" => (String::new(), target.to_string()),
        "app" => {
            let exe = if target.to_lowercase().ends_with(".lnk") { resolve(target).unwrap_or_default() } else { target.to_string() };
            (if exe.to_lowercase().ends_with(".exe") { norm(&exe) } else { String::new() }, String::new())
        }
        _ => (String::new(), String::new()),
    }
}

#[derive(Debug, Default)]
struct Signature {
    kind: String,
    exact: String,
    resolved_exe: String,
    app_id: String,
    family: String,
    is_explorer: bool,
    label: String,
    aliasable: bool,
}

fn signature(kind: &str, label: &str, target: &str, resolve: &dyn Fn(&str) -> Option<String>, families: &HashMap<String, String>) -> Signature {
    let kind = if kind.trim().is_empty() { "app".to_string() } else { kind.trim().to_lowercase() };
    let raw = target.trim();
    let exact = if matches!(kind.as_str(), "app" | "folder" | "file") { norm(raw) } else { raw.to_lowercase() };
    let mut s = Signature { exact, label: label.trim().to_lowercase(), ..Default::default() };
    let mut wrapper = false;
    if kind == "uwp" {
        s.app_id = raw.to_lowercase();
        if let Some((family, _)) = s.app_id.split_once('!') {
            s.family = family.to_string();
        }
    }
    if kind == "app" && !raw.is_empty() {
        let candidate = if raw.to_lowercase().ends_with(".lnk") { resolve(raw).unwrap_or_default() } else { raw.to_string() };
        if candidate.to_lowercase().ends_with(".exe") {
            if GENERIC_WRAPPERS.contains(&basename(&candidate).as_str()) {
                wrapper = true;
            } else {
                s.resolved_exe = norm(&candidate);
            }
        }
        let family = package_family(if s.resolved_exe.is_empty() { raw } else { &s.resolved_exe }).to_lowercase();
        if !family.is_empty() {
            if let Some(id) = families.get(&family) {
                s.app_id = id.to_lowercase();
            }
            s.family = family;
        }
    }
    let exe_base = basename(if s.resolved_exe.is_empty() { &s.exact } else { &s.resolved_exe });
    s.is_explorer = s.app_id == "microsoft.windows.explorer" || (kind == "app" && exe_base == "explorer.exe");
    s.aliasable = kind == "uwp" || raw.to_lowercase().ends_with(".lnk") || wrapper;
    s.kind = kind;
    s
}

fn signatures_match(a: &Signature, b: &Signature) -> bool {
    if !a.exact.is_empty() && a.exact == b.exact {
        return true;
    }
    if a.is_explorer && b.is_explorer {
        return true;
    }
    if !a.resolved_exe.is_empty() && a.resolved_exe == b.resolved_exe {
        return true;
    }
    if (!a.app_id.is_empty() && a.app_id == b.app_id) || (!a.family.is_empty() && a.family == b.family) {
        return true;
    }
    !a.label.is_empty()
        && a.label == b.label
        && matches!(a.kind.as_str(), "app" | "uwp")
        && matches!(b.kind.as_str(), "app" | "uwp")
        && (a.aliasable || b.aliasable)
}

/// Fixado equivalente mesmo quando o alvo difere (.lnk vs .exe, Loja vs Explorer...).
pub fn find_matching_pin<'a>(
    pins: &'a [Pin],
    kind: &str,
    label: &str,
    target: &str,
    resolve: &dyn Fn(&str) -> Option<String>,
    families: &HashMap<String, String>,
) -> Option<&'a Pin> {
    let wanted = signature(kind, label, target, resolve, families);
    pins.iter().find(|p| signatures_match(&wanted, &signature(&p.kind, &p.label, &p.target, resolve, families)))
}

/// As janelas do explorador do Ventude ficam no fixado dele; sem ele, no Explorador de Arquivos
/// fixado (que abre o nosso); sem nenhum dos dois, num item próprio com o ícone do Ventude.
pub fn group_own_explorer(pins: &[Pin], windows: &[WindowInfo], resolve: &dyn Fn(&str) -> Option<String>) -> Vec<WindowInfo> {
    if !windows.iter().any(|w| basename(&w.exe) == OWN_EXPLORER) {
        return windows.to_vec();
    }
    let ids: Vec<(String, String)> = pins.iter().map(|p| pin_identity(&p.kind, &p.target, resolve)).collect();
    let home = ids
        .iter()
        .find(|(exe, _)| basename(exe) == OWN_EXPLORER)
        .or_else(|| ids.iter().find(|(exe, id)| *exe == norm(EXPLORER) || id.eq_ignore_ascii_case("Microsoft.Windows.Explorer")));
    windows
        .iter()
        .map(|w| match home {
            Some((exe, app_id)) if basename(&w.exe) == OWN_EXPLORER => WindowInfo { exe: exe.clone(), app_id: app_id.clone(), ..w.clone() },
            _ => w.clone(),
        })
        .collect()
}

/// Fixados primeiro (na ordem), depois os apps abertos em ordem estável (`order`).
pub fn build_items(
    pins: &[Pin],
    windows: &[WindowInfo],
    families: &HashMap<String, String>,
    order: &[String],
    resolve: &dyn Fn(&str) -> Option<String>,
    app_name: &dyn Fn(&str) -> String,
) -> Vec<DockItem> {
    let mut items: Vec<DockItem> = Vec::new();
    let mut by_exe: HashMap<String, usize> = HashMap::new();
    let mut by_app: HashMap<String, usize> = HashMap::new();
    let mut by_family: HashMap<String, usize> = HashMap::new();
    for pin in pins {
        let (exe, app_id) = pin_identity(&pin.kind, &pin.target, resolve);
        let index = items.len();
        if !exe.is_empty() {
            by_exe.entry(exe.clone()).or_insert(index);
        }
        if !app_id.is_empty() {
            let lower = app_id.to_lowercase();
            by_family.entry(lower.split('!').next().unwrap_or_default().to_string()).or_insert(index);
            by_app.entry(lower).or_insert(index);
        }
        items.push(DockItem {
            key: format!("pin:{}", pin.id),
            label: pin.label.clone(),
            kind: pin.kind.clone(),
            target: pin.target.clone(),
            pin_id: pin.id,
            exe,
            app_id,
            ..Default::default()
        });
    }
    let pinned = items.len();
    for window in windows {
        let exe = norm(&window.exe);
        let family = package_family(&window.exe).to_lowercase();
        let app_id = window.app_id.to_lowercase();
        let found = (!app_id.is_empty()).then(|| by_app.get(&app_id)).flatten()
            .or_else(|| (!family.is_empty()).then(|| by_family.get(&family)).flatten())
            .or_else(|| (!exe.is_empty()).then(|| by_exe.get(&exe)).flatten())
            .copied();
        let index = match found {
            Some(i) => i,
            None => {
                let (kind, target) = match families.get(&family).filter(|_| !family.is_empty()) {
                    Some(id) => ("uwp".to_string(), id.clone()),
                    None => ("app".to_string(), window.exe.clone()),
                };
                let key = if !app_id.is_empty() {
                    format!("app:{app_id}")
                } else if !exe.is_empty() {
                    format!("exe:{exe}")
                } else {
                    format!("hwnd:{}", window.hwnd)
                };
                let index = items.len();
                items.push(DockItem {
                    key,
                    label: friendly_label(&app_name(&window.exe), &window.title),
                    kind,
                    target,
                    exe: exe.clone(),
                    app_id: window.app_id.clone(),
                    ..Default::default()
                });
                if !exe.is_empty() {
                    by_exe.entry(exe).or_insert(index);
                }
                if !app_id.is_empty() {
                    by_app.insert(app_id, index);
                }
                if !family.is_empty() {
                    by_family.entry(family).or_insert(index);
                }
                index
            }
        };
        items[index].windows.push(window.clone());
    }
    let rank: HashMap<&str, usize> = order.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
    items[pinned..].sort_by(|a, b| {
        let ka = rank.get(a.key.as_str()).map(|r| (0, *r, String::new())).unwrap_or((1, 0, format!("{}\0{}", a.label.to_lowercase(), a.key)));
        let kb = rank.get(b.key.as_str()).map(|r| (0, *r, String::new())).unwrap_or((1, 0, format!("{}\0{}", b.label.to_lowercase(), b.key)));
        ka.cmp(&kb)
    });
    items
}

/// Itens da Doca de um monitor: o que tem janela aqui fica normal; o que só tem janela em outro
/// monitor aparece vazado e o clique leva até lá.
pub fn split_by_monitor(items: &[DockItem], monitor: Rect) -> Vec<DockItem> {
    if monitor == (0, 0, 0, 0) {
        return items.to_vec();
    }
    let mut out = Vec::new();
    for item in items {
        if item.windows.is_empty() {
            if item.pinned() {
                out.push(DockItem { other_monitor: false, ..item.clone() });
            }
            continue;
        }
        let here: Vec<WindowInfo> = item.windows.iter().filter(|w| w.monitor == monitor || w.monitor == (0, 0, 0, 0)).cloned().collect();
        if here.is_empty() {
            out.push(DockItem { other_monitor: true, ..item.clone() });
        } else {
            out.push(DockItem { windows: here, other_monitor: false, ..item.clone() });
        }
    }
    out
}

/// Situação de uma Doca agora, para decidir se ela recua.
#[derive(Debug, Default, Clone, Copy)]
pub struct DodgeState {
    pub menu_open: bool,
    pub hover_reveal: bool,
    pub fullscreen: bool,
}

/// A Doca deve recuar para baixo neste instante? Em tela cheia (jogos, vídeos) encostar o mouse
/// embaixo não traz a Doca: só o Lançador (tecla Windows) a chama de volta.
pub fn should_dodge(dock: Rect, foreground: Option<Rect>, mode: &str, state: DodgeState) -> bool {
    if state.menu_open {
        return false;
    }
    if state.fullscreen {
        return true;
    }
    if state.hover_reveal || mode == "sempre" {
        return false;
    }
    if mode == "oculta" {
        return true;
    }
    // "esquivar": só recua se a janela ativa encostar na área da cápsula
    let Some((fl, ft, fr, fb)) = foreground else { return false };
    let (dl, dt, dr, db) = dock;
    fl < dr && fr > dl && ft < db && fb > dt
}

/// O cursor encostou na borda de baixo do monitor (esquerda, topo, direita, baixo)?
pub fn edge_reveal(x: i32, y: i32, screen: Rect) -> bool {
    let (left, _top, right, bottom) = screen;
    left <= x && x < right && bottom - EDGE_PX <= y && y <= bottom + 2
}

/// Fixados iniciais da Doca: os da barra do Windows (pasta "User Pinned\TaskBar").
pub fn windows_taskbar_pins(folder: &std::path::Path) -> Vec<(String, String)> {
    let Ok(read) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut links: Vec<std::path::PathBuf> =
        read.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))).collect();
    links.sort();
    links
        .into_iter()
        .map(|p| (p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), p.to_string_lossy().into_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(id: i64, kind: &str, label: &str, target: &str) -> Pin {
        Pin { id, place: "taskbar".into(), kind: kind.into(), label: label.into(), target: target.into(), position: id }
    }

    fn win(hwnd: isize, exe: &str, title: &str, app_id: &str, monitor: Rect) -> WindowInfo {
        WindowInfo { hwnd, title: title.into(), exe: exe.into(), app_id: app_id.into(), monitor, ..Default::default() }
    }

    fn resolve(lnk: &str) -> Option<String> {
        lnk.contains("Chrome").then(|| r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string())
    }

    fn name(exe: &str) -> String {
        basename(exe).trim_end_matches(".exe").to_string()
    }

    #[test]
    fn families_and_labels() {
        assert_eq!(package_family(r"C:\Program Files\WindowsApps\Claude_6.6395.0.0_x64__pzs8sxrjxfjjc\app\claude.exe"), "Claude_pzs8sxrjxfjjc");
        assert_eq!(package_family(r"C:\Windows\notepad.exe"), "");
        assert_eq!(friendly_label("Steam Client WebHelper", "Steam"), "Steam");
        assert_eq!(friendly_label("Notepad", "a.txt - Bloco de Notas"), "Notepad");
    }

    #[test]
    fn own_explorer_joins_its_pin() {
        let own = r"C:\Programs\Ventude\ventude-explorer.exe";
        let resolve = |lnk: &str| lnk.contains("Ventude").then(|| own.to_string());
        let ours = pin(1, "app", "Explorador do Ventude", r"C:\Menu\Explorador do Ventude.lnk");
        let windows_pin = pin(2, "app", "Explorador de Arquivos", EXPLORER);
        let store_pin = pin(3, "uwp", "Explorador de Arquivos", "Microsoft.Windows.Explorer");
        let m = (0, 0, 1920, 1080);
        let open = vec![win(10, own, "Início", "", m), win(11, r"C:\WINDOWS\Explorer.EXE", "Documentos", "", m)];
        let build = |pins: &[Pin]| build_items(pins, &group_own_explorer(pins, &open, &resolve), &HashMap::new(), &[], &resolve, &name);
        let hwnds = |item: &DockItem| item.windows.iter().map(|w| w.hwnd).collect::<Vec<_>>();
        // só o nosso fixado: a janela acende ele, e a do Windows fica à parte
        let items = build(std::slice::from_ref(&ours));
        assert_eq!((items.len(), hwnds(&items[0]), hwnds(&items[1])), (2, vec![10], vec![11]));
        // os dois fixados: cada um com a sua
        let items = build(&[windows_pin.clone(), ours]);
        assert_eq!((items.len(), hwnds(&items[0]), hwnds(&items[1])), (2, vec![11], vec![10]));
        // só o do Windows fixado: junta com ele
        assert_eq!(hwnds(&build(&[windows_pin])[0]), vec![10, 11]);
        assert_eq!(hwnds(&build(&[store_pin])[0]), vec![10]);
        // nada fixado: item próprio, com o nosso .exe
        let items = build(&[]);
        assert!(items.iter().any(|i| i.target == own && hwnds(i) == [10]));
    }

    #[test]
    fn groups_windows_under_pins() {
        let pins = vec![pin(1, "app", "Google Chrome", r"C:\Users\x\Chrome.lnk"), pin(2, "app", "Explorador", EXPLORER)];
        let m = (0, 0, 1920, 1080);
        let windows = vec![
            win(10, r"C:\Program Files\Google\Chrome\Application\chrome.exe", "Docs", "", m),
            win(11, r"C:\Program Files\Google\Chrome\Application\chrome.exe", "Mail", "", m),
            win(12, r"C:\Tools\zed.exe", "zed", "", m),
            win(13, r"C:\Apps\alpha.exe", "alpha", "", m),
        ];
        let items = build_items(&pins, &windows, &HashMap::new(), &[], &resolve, &name);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].windows.len(), 2);
        assert!(items[1].windows.is_empty());
        // abertos sem fixar: em ordem alfabética quando não há ordem salva
        assert_eq!(items[2].label, "alpha");
        assert_eq!(items[3].label, "zed");
        let ordered = build_items(&pins, &windows, &HashMap::new(), &[r"exe:c:\tools\zed.exe".to_string()], &resolve, &name);
        assert_eq!(ordered[2].label, "zed");
    }

    #[test]
    fn matches_pins_by_identity() {
        let pins = vec![pin(1, "app", "Google Chrome", r"C:\Users\x\Chrome.lnk"), pin(2, "uwp", "Claude", "Claude_pzs8sxrjxfjjc!App")];
        let families = HashMap::new();
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        assert_eq!(find_matching_pin(&pins, "app", "Chrome", chrome, &resolve, &families).map(|p| p.id), Some(1));
        assert_eq!(find_matching_pin(&pins, "app", "Claude", r"C:\x\Claude.lnk", &resolve, &families).map(|p| p.id), Some(2));
        assert!(find_matching_pin(&pins, "app", "Zed", r"C:\Tools\zed.exe", &resolve, &families).is_none());
    }

    #[test]
    fn monitors_and_dodge() {
        let a = (0, 0, 1920, 1080);
        let b = (1920, 0, 3840, 1080);
        let pins = vec![pin(1, "app", "Notas", r"C:\Apps\notas.exe")];
        let windows = vec![win(1, r"C:\Apps\notas.exe", "n", "", b), win(2, r"C:\Apps\zed.exe", "z", "", a)];
        let items = build_items(&pins, &windows, &HashMap::new(), &[], &resolve, &name);
        let here = split_by_monitor(&items, a);
        assert!(here[0].other_monitor);
        assert!(!here[1].other_monitor);
        let dock = (700, 1000, 1220, 1070);
        let state = DodgeState::default();
        assert!(!should_dodge(dock, Some((0, 0, 900, 500)), "esquivar", state));
        assert!(should_dodge(dock, Some((0, 0, 1920, 1040)), "esquivar", state));
        assert!(!should_dodge(dock, Some((0, 0, 1920, 1040)), "sempre", state));
        assert!(should_dodge(dock, None, "oculta", state));
        assert!(!should_dodge(dock, None, "oculta", DodgeState { hover_reveal: true, ..state }));
        assert!(should_dodge(dock, None, "sempre", DodgeState { fullscreen: true, ..state }));
        assert!(edge_reveal(10, 1078, a));
        assert!(!edge_reveal(10, 900, a));
    }
}
