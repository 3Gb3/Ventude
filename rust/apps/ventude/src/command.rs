//! Motor da busca universal (Lançador): monta os resultados e diz o que cada um faz. Porta de
//! `ui/command.py` (`CommandEngine`). As ações são dados (`Action`); quem executa é a ilha.
//!
//! Exemplos: "github", "code" (apps), "/p projetos" (só pastas), "1450 * 5,85" (calculadora),
//! "t: revisar PR", "a: call 15h", "timer 15m", "pomodoro", "cafeina 2h", "wi-fi" (Configurações),
//! "reiniciar". Pastas: Enter abre, Ctrl + Enter abre o Terminal nela e Shift + Enter, o editor.

use std::path::Path;
use std::sync::LazyLock;

use chrono::{Duration as Days, NaiveDate, NaiveTime};
use regex::Regex;
use ventude_core::search::{Entry, parse_filter};
use ventude_core::store::{Pin, Shortcut};
use ventude_core::{apps, calc, sites, timer};

/// O que um resultado faz quando escolhido.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Copy(String),
    Task(String),
    Event { title: String, day: NaiveDate, start: Option<NaiveTime>, end: Option<NaiveTime> },
    Timer(f64),
    Pomodoro,
    StopTimer,
    Caffeine(Option<f64>),
    CaffeineOff,
    Power(&'static str),
    /// Aba da ilha ("weather", "tasks"...).
    Tab(&'static str),
    Settings,
    /// App, arquivo, pasta, site, item do sistema ou app da Loja (o que fixados e atalhos guardam).
    Open { kind: String, target: String, label: String },
    Reveal(String),
    Web(String),
    Terminal(String),
    Editor(String),
    Agent(String),
    Activate(isize),
    /// Mostra o texto como QR Code na ilha.
    Qr(String),
    /// Ferramenta de tela: "color" (conta-gotas) ou "ocr" (capturar texto).
    Tool(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    /// Ícone de traço do Ventude.
    pub icon: &'static str,
    pub title: String,
    pub subtitle: String,
    pub section: &'static str,
    /// app | uwp | folder | file | system | url | web | project | calc | power | window | ventude
    pub kind: &'static str,
    /// O que fixar (caminho, AppID, ms-settings:, link).
    pub target: String,
    /// Para o ícone real (vazio: usa o ícone de traço).
    pub path: String,
    /// Destrutivo: pede Enter de novo.
    pub confirm: bool,
    pub run: Action,
    /// Ctrl + Enter
    pub ctrl: Option<Action>,
    /// Shift + Enter
    pub shift: Option<Action>,
}

impl Command {
    fn new(icon: &'static str, title: impl Into<String>, subtitle: impl Into<String>, run: Action) -> Self {
        Self {
            icon,
            title: title.into(),
            subtitle: subtitle.into(),
            section: "Ventude",
            kind: "ventude",
            target: String::new(),
            path: String::new(),
            confirm: false,
            run,
            ctrl: None,
            shift: None,
        }
    }

    fn section(mut self, section: &'static str) -> Self {
        self.section = section;
        self
    }

    fn kind(mut self, kind: &'static str) -> Self {
        self.kind = kind;
        self
    }

    fn folder_actions(mut self, folder: &str) -> Self {
        self.ctrl = Some(Action::Terminal(folder.into()));
        self.shift = Some(Action::Editor(folder.into()));
        self
    }
}

/// Janela aberta (para "Janelas" na busca).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenWindow {
    pub hwnd: isize,
    pub title: String,
    pub app: String,
    pub exe: String,
}

/// O que a busca precisa saber do resto do Ventude.
#[derive(Default)]
pub struct Context<'a> {
    pub pins: &'a [Pin],
    pub shortcuts: &'a [Shortcut],
    /// Abas ligadas da ilha.
    pub tabs: &'a [&'static str],
    pub timer_running: bool,
    pub power_pending: bool,
    pub windows: &'a [OpenWindow],
    pub today: Option<NaiveDate>,
}

const TAB_WORDS: &[(&str, &str, &str, &[&str])] = &[
    ("home", "Início", "home", &["inicio", "início", "home"]),
    ("limits", "IAs", "gauge", &["ias", "ia", "limites", "claude", "gemini", "grok"]),
    ("hardware", "Sistema", "cpu", &["sistema", "cpu", "gpu", "ram", "memória", "memoria", "rede", "hardware", "ping"]),
    ("audio", "Áudio", "volume", &["áudio", "audio", "som", "volume", "microfone", "mixer", "fones"]),
    ("agenda", "Calendário", "calendar", &["agenda", "calendario", "calendário"]),
    ("tasks", "Tarefas", "check-square", &["tarefas", "todo"]),
    ("weather", "Clima", "sun", &["clima", "tempo", "previsao", "previsão"]),
    ("market", "Mercado", "chart", &["mercado", "ações", "acoes", "bolsa", "dolar", "dólar"]),
    ("news", "Notícias", "news", &["notícias", "noticias", "news"]),
    ("shortcuts", "Atalhos", "apps", &["atalhos", "favoritos"]),
    ("shelf", "Estante", "inbox", &["estante", "prateleira", "copiados", "histórico", "historico"]),
];
const SETTINGS_WORDS: &[&str] = &["ajustes", "configurações", "configuracoes", "settings", "ventude"];
const CAFFEINE_WORDS: &[&str] = &["cafeina", "cafeína", "caffeine", "acordado"];

static TIME_AT_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s+(\d{1,2}(?:[:h]\d{0,2})?(?:\s*-\s*\d{1,2}(?:[:h]\d{0,2})?)?)\s*$").expect("regex")
});
static TIMES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d{1,2})(?:[:h.](\d{2}))?").expect("regex"));
static PATH_LIKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([a-zA-Z]:[/\\]|~(?:[/\\]|$)|%[A-Za-z_][A-Za-z0-9_()]*%)").expect("regex"));
static APP_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w.-]+![\w.-]+$|^[\w-]+(\.[\w-]+){2,}$").expect("regex"));

pub const MISSING: &str = "O caminho não existe mais.";

/// "14", "14:30", "14h", "9-10", "14:00 - 15:30" → (início, fim). Erro se não for um horário.
pub fn parse_times(text: &str) -> Result<(Option<NaiveTime>, Option<NaiveTime>), ()> {
    let mut times = Vec::new();
    for cap in TIMES.captures_iter(text).take(2) {
        let h: u32 = cap[1].parse().map_err(|_| ())?;
        let m: u32 = cap.get(2).map(|m| m.as_str().parse().unwrap_or(99)).unwrap_or(0);
        times.push(NaiveTime::from_hms_opt(h, m, 0).ok_or(())?);
    }
    if !text.trim().is_empty() && times.is_empty() {
        return Err(());
    }
    Ok((times.first().copied(), times.get(1).copied()))
}

/// "call 15h" / "dentista amanhã 9h-10h" → (título, dia, início, fim).
pub fn parse_event(text: &str, today: NaiveDate) -> (String, NaiveDate, Option<NaiveTime>, Option<NaiveTime>) {
    let mut day = today;
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if words.iter().any(|w| matches!(w.to_lowercase().as_str(), "amanhã" | "amanha")) {
        day = today + Days::days(1);
    }
    words.retain(|w| !matches!(w.to_lowercase().as_str(), "amanhã" | "amanha" | "hoje"));
    let mut text = words.join(" ");
    let (mut start, mut end) = (None, None);
    if let Some(m) = TIME_AT_END.captures(&text)
        && let Ok((s, e)) = parse_times(&m[1])
    {
        start = s;
        end = e;
        let cut = m.get(0).map(|g| g.start()).unwrap_or(text.len());
        text.truncate(cut);
    }
    (text.trim().to_string(), day, start, end)
}

/// "cafeina" → (ligar, sem fim); "cafeina 30m" → (ligar, 1800 s); "cafeina off" → (desligar, None).
pub fn parse_caffeine(text: &str) -> Option<(bool, Option<f64>)> {
    let lowered = text.trim().to_lowercase();
    for word in CAFFEINE_WORDS {
        if lowered == *word || lowered.starts_with(&format!("{word} ")) {
            let rest = lowered[word.len()..].trim();
            if matches!(rest, "off" | "parar" | "desligar" | "não" | "nao") {
                return Some((false, None));
            }
            if rest.is_empty() || matches!(rest, "on" | "ligar") {
                return Some((true, None));
            }
            return timer::parse_duration(rest).map(|s| (true, Some(s)));
        }
    }
    if matches!(lowered.as_str(), "parar cafeina" | "parar cafeína" | "desligar cafeina" | "desligar cafeína") {
        return Some((false, None));
    }
    None
}

/// AppUserModelID de app da Loja/MSIX ("Claude_pzs8sxrjxfjjc!Claude"): sem barra nem unidade.
pub fn looks_like_app_id(target: &str) -> bool {
    APP_ID.is_match(target.trim())
}

/// Nome para mostrar de um alvo sem rótulo.
pub fn default_label(target: &str, kind: &str) -> String {
    if kind == "url" {
        let host = target.split("://").nth(1).unwrap_or(target).split(['/', '?', '#', ':']).next().unwrap_or(target);
        let host = host.strip_prefix("www.").unwrap_or(host);
        return ventude_core::fmt::capitalize(host.split('.').next().unwrap_or(host));
    }
    let p = Path::new(target);
    let name = if p.extension().is_some() { p.file_stem() } else { p.file_name() };
    name.map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| target.to_string())
}

const FILE_LOOK: &[(&str, &str, &str)] = &[
    ("image", "image", "Imagens"),
    ("video", "play", "Vídeos"),
    ("audio", "music", "Músicas"),
    ("document", "document", "Documentos"),
    ("archive", "file", "Arquivos"),
];

pub fn entry_command(entry: &Entry) -> Command {
    let open = Action::Open { kind: entry.kind.clone(), target: entry.path.clone(), label: entry.name.clone() };
    if entry.kind == "file" {
        let category = entry.category();
        let (icon, section) =
            FILE_LOOK.iter().find(|(c, _, _)| *c == category).map(|(_, i, s)| (*i, *s)).unwrap_or(("file", "Arquivos"));
        let parent = Path::new(&entry.path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut c = Command::new(icon, &entry.name, parent, open).section(section).kind("file");
        c.target = entry.path.clone();
        c.path = entry.path.clone();
        c.ctrl = Some(Action::Reveal(entry.path.clone()));
        return c;
    }
    let project = entry.kind == "folder" && entry.is_project;
    let (icon, subtitle, section, kind) = match entry.kind.as_str() {
        "app" => ("apps", "Aplicativo".to_string(), "Apps", "app"),
        "uwp" => ("apps", "Aplicativo".to_string(), "Apps", "uwp"),
        _ if project => (
            "folder",
            if entry.branch.is_empty() { entry.path.clone() } else { format!("{} · {}", entry.branch, entry.path) },
            "Projetos",
            "project",
        ),
        _ => ("folder", entry.path.clone(), "Pastas", "folder"),
    };
    let mut c = Command::new(icon, &entry.name, subtitle, open).section(section).kind(kind);
    c.target = entry.path.clone();
    c.path = if entry.kind == "uwp" { format!("shell:AppsFolder\\{}", entry.path) } else { entry.path.clone() };
    if entry.is_folder() {
        c = c.folder_actions(&entry.path);
    }
    c
}

fn saved_command(kind: &str, target: &str, label: &str, section: &'static str) -> Command {
    let icon = match kind {
        "url" => "globe",
        "folder" => "folder",
        _ => "external",
    };
    let known: &'static str = match kind {
        "app" => "app",
        "uwp" => "uwp",
        "folder" => "folder",
        "file" => "file",
        "system" => "system",
        "url" => "url",
        _ => "app",
    };
    let open = Action::Open { kind: kind.into(), target: target.into(), label: label.into() };
    let mut c = Command::new(icon, label, target, open).section(section).kind(known);
    c.target = target.into();
    c.path = match kind {
        "url" | "system" => String::new(),
        "uwp" => format!("shell:AppsFolder\\{target}"),
        _ => target.into(),
    };
    if kind == "folder" {
        c = c.folder_actions(target);
    }
    c
}

pub fn pin_command(pin: &Pin) -> Command {
    saved_command(&pin.kind, &pin.target, &pin.label, "Fixados")
}

pub fn shortcut_command(s: &Shortcut) -> Command {
    saved_command(&s.kind, &s.target, &s.label, "Atalhos")
}

fn system_command(item: &apps::SystemItem) -> Command {
    let open = Action::Open { kind: "system".into(), target: item.target.into(), label: item.title.into() };
    let mut c = Command::new(item.icon, item.title, "Sistema", open).section("Configurações").kind("system");
    c.target = item.target.into();
    c
}

fn site_command(site: &sites::Site) -> Command {
    let open = Action::Open { kind: "url".into(), target: site.url.into(), label: site.name.into() };
    let mut c = Command::new("globe", site.name, format!("{} · Abrir no navegador", site.host()), open).section("Sites").kind("url");
    c.target = site.url.into();
    c
}

fn url_command(text: &str, url: &str) -> Command {
    let open = Action::Open { kind: "url".into(), target: url.into(), label: text.trim().into() };
    let mut c = Command::new("globe", format!("Abrir {}", text.trim()), "Site · Abre no navegador", open).section("Sites").kind("url");
    c.target = url.into();
    c
}

fn web_command(text: &str) -> Command {
    let mut c = Command::new("globe", format!("Pesquisar na web: {text}"), "Abre no navegador", Action::Web(text.into()))
        .section("Web")
        .kind("web");
    c.target = text.into();
    c
}

fn window_commands(windows: &[OpenWindow], query: &str, limit: usize) -> Vec<Command> {
    let q = query.trim().to_lowercase();
    if q.chars().count() < 2 {
        return Vec::new();
    }
    windows
        .iter()
        .filter(|w| w.title.to_lowercase().contains(&q) || w.app.to_lowercase().contains(&q))
        .take(limit)
        .map(|w| {
            let mut c = Command::new("external", &w.title, format!("{} · Janela aberta", w.app), Action::Activate(w.hwnd))
                .section("Janelas")
                .kind("window");
            c.path = w.exe.clone();
            c
        })
        .collect()
}

/// Busca vazia: os fixados do Iniciar.
pub fn start_suggestions(ctx: &Context, limit: usize) -> Vec<Command> {
    ctx.pins.iter().take(limit).map(pin_command).collect()
}

/// "C:\Users", "~\Downloads", "%appdata%": abre direto o caminho (se existir) e as pastas dentro.
fn direct_path_commands(raw: &str, limit: usize) -> Vec<Command> {
    let mut text = raw.trim().to_string();
    if let Some(rest) = text.strip_prefix('~')
        && let Some(home) = std::env::var_os("USERPROFILE")
    {
        text = format!("{}{}", home.to_string_lossy(), rest);
    }
    if text.starts_with('%')
        && let Some(end) = text[1..].find('%')
    {
        let name = &text[1..=end];
        if let Some(value) = std::env::var_os(name) {
            text = format!("{}{}", value.to_string_lossy(), &text[end + 2..]);
        }
    }
    let path = Path::new(&text);
    let mut out = Vec::new();
    if path.exists() {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| text.clone());
        let mut entry = Entry::new(&name, &text, if path.is_dir() { "folder" } else { "file" });
        entry.key = name.to_lowercase();
        out.push(entry_command(&entry));
    }
    // Dentro da pasta: o que começa com o resto do texto.
    let (folder, prefix) = if path.is_dir() && (text.ends_with('\\') || text.ends_with('/')) {
        (path.to_path_buf(), String::new())
    } else {
        (
            path.parent().map(Path::to_path_buf).unwrap_or_default(),
            path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default(),
        )
    };
    if let Ok(read) = std::fs::read_dir(&folder) {
        let mut children: Vec<_> = read
            .flatten()
            .filter(|c| c.file_name().to_string_lossy().to_lowercase().starts_with(&prefix))
            .filter(|c| c.path() != path)
            .take(limit * 4)
            .collect();
        children.sort_by_key(|c| (!c.path().is_dir(), c.file_name().to_string_lossy().to_lowercase()));
        for child in children.into_iter().take(limit.saturating_sub(out.len())) {
            let p = child.path();
            let name = child.file_name().to_string_lossy().into_owned();
            let entry = Entry::new(&name, &p.to_string_lossy(), if p.is_dir() { "folder" } else { "file" });
            out.push(entry_command(&entry));
        }
    }
    out
}

/// Prefixos do Lançador: "/" só pastas, "?" web, "=" calculadora, ">" Configurações, "@" sites,
/// "!" energia.
fn scoped_commands(scope: char, query: &str, entries: &[Entry], ctx: &Context, limit: usize) -> Vec<Command> {
    match scope {
        '?' if !query.is_empty() => vec![web_command(query)],
        '=' => calc::calculate(query)
            .map(|r| {
                vec![Command::new("calculator", format!("= {r}"), "Enter copia o resultado", Action::Copy(r)).section("Calculadora").kind("calc")]
            })
            .unwrap_or_default(),
        '>' => apps::match_system(query, limit).into_iter().map(system_command).collect(),
        '@' => sites::matching(query, limit).into_iter().map(site_command).collect(),
        '!' => power_commands(if query.is_empty() { "energia" } else { query }, ctx),
        '/' => entries.iter().filter(|e| e.is_folder()).take(limit).map(entry_command).collect(),
        _ => Vec::new(),
    }
}

fn power_commands(text: &str, ctx: &Context) -> Vec<Command> {
    ventude_win::power::matching(text)
        .into_iter()
        .filter(|a| !a.needs_update || ctx.power_pending)
        .map(|a| {
            let subtitle = if a.destructive { "Energia · Enter duas vezes para confirmar" } else { "Energia" };
            let mut c = Command::new(a.icon, a.title, subtitle, Action::Power(a.key)).section("Energia").kind("power");
            c.confirm = a.destructive;
            c
        })
        .collect()
}

/// O texto pede uma busca de arquivos/apps (o que o trabalhador em segundo plano faz)?
pub fn wants_entries(text: &str) -> Option<String> {
    let text = text.trim();
    let first = text.chars().next()?;
    if first == '/' {
        let rest = text[1..].trim();
        return (!rest.is_empty()).then(|| format!("/p {rest}"));
    }
    if matches!(first, '>' | '@' | '=' | '?' | '!') || PATH_LIKE.is_match(text) {
        return None;
    }
    (text.chars().count() >= 2).then(|| text.to_string())
}

/// Resultados para o texto digitado. `entries` são os apps/arquivos já achados pelo índice.
pub fn commands(text: &str, entries: &[Entry], ctx: &Context, limit: usize) -> Vec<Command> {
    let text = text.trim();
    if text.is_empty() {
        return start_suggestions(ctx, limit);
    }
    let first = text.chars().next().unwrap_or(' ');
    if matches!(first, '>' | '@' | '/' | '=' | '?' | '!') {
        let mut out = scoped_commands(first, text[first.len_utf8()..].trim(), entries, ctx, limit);
        out.truncate(limit);
        return out;
    }
    if PATH_LIKE.is_match(text) {
        let direct = direct_path_commands(text, limit);
        if !direct.is_empty() {
            return direct;
        }
    }
    let lowered = text.to_lowercase();
    let today = ctx.today.unwrap_or_else(|| chrono::Local::now().date_naive());
    let mut out: Vec<Command> = Vec::new();
    if let Some(result) = calc::calculate(text) {
        out.push(Command::new("calculator", format!("= {result}"), "Enter copia o resultado", Action::Copy(result)).section("Calculadora").kind("calc"));
    }
    let lower_ascii = lowered.as_str();
    for prefix in ["t:", "tarefa "] {
        if lower_ascii.starts_with(prefix) {
            let body = text[prefix.len()..].trim();
            if !body.is_empty() {
                out.push(Command::new("check-square", format!("Criar tarefa: {body}"), "Tarefas", Action::Task(body.into())));
            }
        }
    }
    for prefix in ["a:", "agenda "] {
        if lower_ascii.starts_with(prefix) {
            let (title, day, start, end) = parse_event(&text[prefix.len()..], today);
            if !title.is_empty() {
                let mut when = if day == today { "hoje".to_string() } else { "amanhã".to_string() };
                if let Some(s) = start {
                    when += &format!(" · {}", s.format("%H:%M"));
                    if let Some(e) = end {
                        when += &format!("–{}", e.format("%H:%M"));
                    }
                }
                out.push(Command::new("calendar", format!("Agendar: {title}"), when, Action::Event { title, day, start, end }));
            }
        }
    }
    for prefix in ["timer ", "t "] {
        if lower_ascii.starts_with(prefix)
            && let Some(seconds) = timer::parse_duration(&text[prefix.len()..])
        {
            out.push(Command::new("clock", format!("Timer de {}", timer::countdown(seconds)), "Aparece na ilha", Action::Timer(seconds)));
            break;
        }
    }
    if let Some((on, seconds)) = parse_caffeine(text) {
        if on {
            let when = seconds.map(|s| format!("por {}", timer::countdown(s))).unwrap_or_else(|| "até você desligar".into());
            out.push(Command::new("coffee", format!("Cafeína {when}"), "Tela sempre acesa", Action::Caffeine(seconds)));
        } else {
            out.push(Command::new("coffee", "Desligar a Cafeína", "O PC volta a dormir", Action::CaffeineOff));
        }
    }
    if lower_ascii.starts_with("qr ") {
        let body = text[3..].trim();
        if !body.is_empty() {
            out.push(Command::new("qr", "Mostrar QR Code", body.chars().take(60).collect::<String>(), Action::Qr(body.into())));
        }
    }
    if matches!(lower_ascii, "cor" | "conta-gotas" | "contagotas" | "color") {
        out.push(Command::new("pipette", "Conta-gotas", "Copia a cor de qualquer ponto da tela", Action::Tool("color")));
    }
    if matches!(lower_ascii, "ocr" | "texto" | "capturar texto") {
        out.push(Command::new("scan", "Capturar texto da tela (OCR)", "Copia o texto da região escolhida", Action::Tool("ocr")));
    }
    if matches!(lower_ascii, "pomodoro" | "foco") {
        out.push(Command::new("clock", "Pomodoro: 25 min de foco + 5 de pausa", "Timer", Action::Pomodoro));
    }
    if matches!(lower_ascii, "parar" | "parar timer" | "stop") && ctx.timer_running {
        out.push(Command::new("close", "Parar o timer", "Timer", Action::StopTimer));
    }
    out.extend(window_commands(ctx.windows, text, 3));
    for pin in ctx.pins {
        if pin.label.to_lowercase().contains(&lowered) || pin.target.to_lowercase().contains(&lowered) {
            out.push(pin_command(pin));
        }
    }
    out.extend(power_commands(text, ctx));
    let mut tabs: Vec<Command> = Vec::new();
    for (key, title, icon, words) in TAB_WORDS {
        if ctx.tabs.contains(key) && words.iter().any(|w| w.starts_with(&lowered) || lowered.starts_with(w)) {
            tabs.push(Command::new(icon, format!("Abrir {title}"), "Aba do Ventude", Action::Tab(key)));
        }
    }
    if lowered.chars().count() >= 3 && SETTINGS_WORDS.iter().any(|w| w.starts_with(&lowered)) {
        tabs.push(Command::new("settings", "Abrir os Ajustes do Ventude", "Ventude", Action::Settings));
    }
    for s in ctx.shortcuts {
        if s.label.to_lowercase().contains(&lowered) || s.target.to_lowercase().contains(&lowered) {
            out.push(shortcut_command(s));
        }
    }
    let url = sites::as_url(text);
    if !url.is_empty() {
        out.insert(0, url_command(text, &url)); // "terra.com.br" abre direto
    }
    if text.chars().count() >= 2 {
        let (query, kind_filter) = parse_filter(text);
        let found: Vec<Command> = entries.iter().map(entry_command).collect();
        let app_titles: Vec<String> =
            found.iter().filter(|c| matches!(c.kind, "app" | "uwp")).map(|c| c.title.to_lowercase()).collect();
        out.extend(found.iter().filter(|c| matches!(c.kind, "app" | "uwp")).cloned());
        if kind_filter.is_empty() && url.is_empty() {
            out.extend(sites::matching(&query, 2).into_iter().map(site_command));
        }
        out.extend(found.iter().filter(|c| c.kind == "project").cloned());
        out.extend(
            apps::match_system(text, 4).into_iter().filter(|i| !app_titles.contains(&i.title.to_lowercase())).map(system_command),
        );
        out.extend(found.iter().filter(|c| !matches!(c.kind, "app" | "uwp" | "project")).cloned());
    }
    out.extend(tabs);
    if text.chars().count() >= 2 {
        out.push(web_command(text));
    }
    dedupe(out, limit)
}

fn dedupe(out: Vec<Command>, limit: usize) -> Vec<Command> {
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut unique = Vec::new();
    for c in out {
        let key = (c.title.to_lowercase(), if c.target.is_empty() { c.subtitle.to_lowercase() } else { c.target.to_lowercase() });
        // Mesmo app por dois caminhos (atalho e Loja): fica o primeiro.
        let same_app = matches!(c.kind, "app" | "uwp")
            && unique.iter().any(|u: &Command| matches!(u.kind, "app" | "uwp") && u.title.eq_ignore_ascii_case(&c.title));
        if seen.contains(&key) || same_app {
            continue;
        }
        seen.push(key);
        unique.push(c);
        if unique.len() >= limit {
            break;
        }
    }
    unique
}

/// Ordem das seções na lista (como no Python).
pub const SECTION_ORDER: &[&str] = &[
    "Calculadora", "Janelas", "Fixados", "Apps", "Sites", "Projetos", "Configurações", "Pastas", "Imagens", "Vídeos", "Músicas",
    "Documentos", "Arquivos", "Atalhos", "Ventude", "Energia", "Web",
];

/// Abre qualquer coisa que a busca, os fixados e os atalhos guardam.
pub fn open_target(kind: &str, target: &str, explorer: Option<&Path>) -> Result<(), String> {
    let lower = target.to_lowercase();
    if kind == "url" {
        return ventude_win::launch::open(target, 0);
    }
    if kind == "system" || lower.starts_with("shell:") || lower.starts_with("ms-settings:") {
        return ventude_win::launch::open(target, 0);
    }
    let path = Path::new(target);
    if kind == "uwp" || (!path.exists() && looks_like_app_id(target)) {
        return ventude_win::launch::open_app_id(target);
    }
    if !path.exists() {
        return Err(MISSING.into());
    }
    if path.is_dir()
        && let Some(exe) = explorer
    {
        return spawn(exe, &[target]);
    }
    ventude_win::launch::open(target, 0)
}

pub const WINDOWS_EXPLORER: &str = r"C:\Windows\explorer.exe";

/// É o Explorador de Arquivos do Windows (pelo .exe, pelo AppID ou pelo atalho do Menu Iniciar)?
pub fn is_windows_explorer(target: &str, label: &str) -> bool {
    target.eq_ignore_ascii_case(WINDOWS_EXPLORER)
        || target.eq_ignore_ascii_case("Microsoft.Windows.Explorer")
        || (target.to_lowercase().ends_with(".lnk") && matches!(label.to_lowercase().as_str(), "explorador de arquivos" | "file explorer"))
}

/// Mostra o arquivo na pasta (no explorador do Ventude, se houver).
pub fn reveal(path: &str, explorer: Option<&Path>) -> Result<(), String> {
    match explorer {
        Some(exe) => spawn(exe, &["--select", path]),
        None => ventude_win::launch::reveal_in_windows_explorer(path),
    }
}

fn spawn(exe: &Path, args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new(exe).args(args).creation_flags(0x0800_0000).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Busca na web pelo Google.
pub fn web_url(text: &str) -> String {
    format!("https://www.google.com/search?q={}", ventude_limits::net::encode(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn t(h: u32, m: u32) -> Option<NaiveTime> {
        NaiveTime::from_hms_opt(h, m, 0)
    }

    #[test]
    fn recognizes_windows_explorer() {
        assert!(is_windows_explorer(r"c:\windows\EXPLORER.EXE", "Explorador"));
        assert!(is_windows_explorer("Microsoft.Windows.Explorer", "Explorador de Arquivos"));
        assert!(is_windows_explorer(r"C:\x\File Explorer.lnk", "File Explorer"));
        assert!(!is_windows_explorer(r"C:\x\Internet Explorer.lnk", "Internet Explorer"));
        assert!(!is_windows_explorer(r"C:\x\Explorador do Ventude.lnk", "Explorador do Ventude"));
    }

    #[test]
    fn events_and_times() {
        let today = d(2026, 12, 17);
        assert_eq!(parse_event("call 15h", today), ("call".into(), today, t(15, 0), None));
        assert_eq!(parse_event("dentista amanhã 9h-10h", today), ("dentista".into(), d(2026, 12, 18), t(9, 0), t(10, 0)));
        assert_eq!(parse_event("reunião 14:00 - 15:30", today), ("reunião".into(), today, t(14, 0), t(15, 30)));
        assert_eq!(parse_event("revisar contrato", today), ("revisar contrato".into(), today, None, None));
        assert!(parse_times("25h").is_err());
        assert!(parse_times("abc").is_err());
    }

    #[test]
    fn caffeine_words() {
        assert_eq!(parse_caffeine("cafeina"), Some((true, None)));
        assert_eq!(parse_caffeine("cafeína 30m"), Some((true, Some(1800.0))));
        assert_eq!(parse_caffeine("cafeina off"), Some((false, None)));
        assert_eq!(parse_caffeine("café"), None);
    }

    #[test]
    fn app_ids_and_labels() {
        assert!(looks_like_app_id("Claude_pzs8sxrjxfjjc!Claude"));
        assert!(looks_like_app_id("Microsoft.Windows.Explorer"));
        assert!(!looks_like_app_id(r"C:\Program Files\App\app.exe"));
        assert_eq!(default_label("https://www.github.com/x", "url"), "Github");
        assert_eq!(default_label(r"C:\Apps\Claude.lnk", "app"), "Claude");
        assert_eq!(default_label(r"C:\Projetos", "folder"), "Projetos");
    }

    #[test]
    fn builds_results() {
        let ctx = Context { tabs: &["weather", "tasks"], today: Some(d(2026, 12, 17)), ..Default::default() };
        let apps = vec![Entry::new("Claude", r"C:\Start\Claude.lnk", "app")];
        let out = commands("claude", &apps, &ctx, 8);
        assert_eq!(out[0].title, "Claude");
        assert_eq!(out[0].section, "Apps");
        assert!(out.iter().any(|c| c.section == "Sites" && c.title == "Claude"));
        assert_eq!(out.last().unwrap().section, "Web");

        let out = commands("2+2", &[], &ctx, 8);
        assert_eq!(out[0].run, Action::Copy("4".into()));

        let out = commands("t: revisar PR", &[], &ctx, 8);
        assert_eq!(out[0].run, Action::Task("revisar PR".into()));

        let out = commands("timer 15m", &[], &ctx, 8);
        assert_eq!(out[0].run, Action::Timer(900.0));

        let out = commands("clima", &[], &ctx, 8);
        assert!(out.iter().any(|c| c.run == Action::Tab("weather")));

        let out = commands("terra.com.br", &[], &ctx, 8);
        assert_eq!(out[0].kind, "url");
        assert_eq!(out[0].target, "https://terra.com.br");

        let out = commands("reiniciar", &[], &ctx, 8);
        let restart = out.iter().find(|c| c.run == Action::Power("restart")).unwrap();
        assert!(restart.confirm);

        let out = commands("?gatos", &[], &ctx, 8);
        assert_eq!(out, vec![web_command("gatos")]);
        assert_eq!(wants_entries("/proj"), Some("/p proj".into()));
        assert_eq!(wants_entries("=2+2"), None);
        assert_eq!(wants_entries("c"), None);
    }

    #[test]
    fn same_app_twice_shows_once() {
        let ctx = Context::default();
        let apps = vec![Entry::new("Claude", r"C:\Start\Claude.lnk", "app"), Entry::new("Claude", "Claude_pzs8sxrjxfjjc!Claude", "uwp")];
        let out = commands("claude", &apps, &ctx, 8);
        assert_eq!(out.iter().filter(|c| matches!(c.kind, "app" | "uwp")).count(), 1);
    }
}
