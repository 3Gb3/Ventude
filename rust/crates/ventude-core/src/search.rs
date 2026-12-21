//! Busca universal: pontuação (a mesma da versão em Python, `services/indexer.py`), apelidos dos apps,
//! filtros (`img:`, `/p`...) e o índice enxuto de pastas e arquivos de todos os discos.
//!
//! O índice guarda só caminho e nome em minúsculas, num texto único (`blob`) onde cada nome começa
//! depois de um `\n`: achar candidatos é uma busca de substring, instantânea com centenas de milhares
//! de itens.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const FOLDER_LIMIT: usize = 200_000;
pub const FILE_LIMIT: usize = 200_000;
pub const SCAN_BUDGET: Duration = Duration::from_secs(150);
pub const MAX_CANDIDATES: usize = 4000;

pub const SKIP_APPS: [&str; 9] =
    ["uninstall", "desinstalar", "remover ", "readme", "leia-me", "help", "ajuda", "website", "manual"];

pub const IGNORED: [&str; 51] = [
    "node_modules", ".git", ".hg", ".svn", ".venv", "venv", "env", "__pycache__", ".pytest_cache", ".mypy_cache",
    ".ruff_cache", ".tox", "application data", "$recycle.bin", "system volume information", "windows.old",
    "recovery", "perflogs", "msocache", "config.msi", "$windows.~bt", "$windows.~ws", "$winreagent", ".cache",
    "build", "dist", "target", "out", ".idea", ".vs", ".vscode", ".gradle", ".m2", ".nuget", ".npm", ".cargo",
    ".rustup", "site-packages", "onedrivetemp", "temp", "tmp", "cache", "caches", "cookies", "local settings",
    "nethood", "printhood", "sendto", "start menu", "templates", "winsxs",
];

/// Pastas do sistema que aparecem na busca alguns níveis para dentro, sem arquivos.
pub fn shallow_depth(name: &str) -> Option<u32> {
    let lowered = name.to_lowercase();
    match lowered.as_str() {
        "appdata" => Some(3),
        "programdata" => Some(2),
        "program files" | "program files (x86)" => Some(3),
        "windows" => Some(1),
        _ if lowered.starts_with('.') => Some(2),
        _ => None,
    }
}

pub fn skip_dir(name: &str) -> bool {
    let lowered = name.to_lowercase();
    IGNORED.contains(&lowered.as_str()) || lowered.starts_with('$') || lowered.starts_with('~')
}

pub fn alias_targets(query: &str) -> &'static [&'static str] {
    match query {
        "lol" => &["league of legends"],
        "vava" | "valo" => &["valorant"],
        "disc" | "dc" => &["discord"],
        "cs" | "cs2" | "csgo" => &["counter-strike", "counter strike"],
        "mine" | "mc" => &["minecraft"],
        "zap" | "zapzap" | "wpp" | "wsp" | "whats" => &["whatsapp"],
        "insta" => &["instagram"],
        "yt" => &["youtube"],
        "ff" => &["free fire", "firefox"],
        "r6" => &["rainbow six"],
        "ow" => &["overwatch"],
        "tft" => &["teamfight tactics"],
        "bf" => &["battlefield"],
        "pubg" => &["pubg", "battlegrounds"],
        "fn" => &["fortnite"],
        "gpt" => &["chatgpt"],
        "vscode" => &["visual studio code"],
        "ps" => &["photoshop", "powershell"],
        "pr" => &["premiere"],
        "ppt" => &["powerpoint"],
        "xls" => &["excel"],
        "cmd" => &["prompt de comando", "command prompt", "terminal"],
        "tt" => &["tiktok"],
        "spot" => &["spotify"],
        "tlg" => &["telegram"],
        "bnet" => &["battle.net"],
        "config" => &["configurações", "settings"],
        "calc" => &["calculadora", "calculator"],
        _ => &[],
    }
}

const IMAGE_EXT: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".heic", ".heif", ".tif", ".tiff", ".svg", ".avif", ".ico",
    ".psd", ".raw", ".cr2", ".nef", ".arw", ".dng",
];
const VIDEO_EXT: &[&str] =
    &[".mp4", ".mkv", ".avi", ".mov", ".wmv", ".webm", ".flv", ".m4v", ".mpg", ".mpeg", ".3gp", ".m2ts"];
const AUDIO_EXT: &[&str] = &[
    ".mp3", ".wav", ".flac", ".aac", ".ogg", ".m4a", ".wma", ".opus", ".aiff", ".aif", ".mid", ".midi", ".amr",
];
const DOC_EXT: &[&str] = &[
    ".pdf", ".doc", ".docx", ".xls", ".xlsx", ".xlsm", ".ppt", ".pptx", ".odt", ".ods", ".odp", ".txt", ".md",
    ".rtf", ".csv", ".epub",
];
const ARCHIVE_EXT: &[&str] = &[".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".iso"];

/// Extensão em minúsculas com o ponto (".jpg"), como o `os.path.splitext` do Python.
pub fn extension(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let trimmed = name.trim_start_matches('.');
    match trimmed.rfind('.') {
        Some(i) => trimmed[i..].to_lowercase(),
        None => String::new(),
    }
}

/// Nome sem a extensão ("foto.jpg" -> "foto"; ".bashrc" fica igual).
pub fn stem(name: &str) -> &str {
    let lead = name.len() - name.trim_start_matches('.').len();
    match name[lead..].rfind('.') {
        Some(i) => &name[..lead + i],
        None => name,
    }
}

/// image | video | audio | document | archive | file, pela extensão.
pub fn category_of(path: &str) -> &'static str {
    let ext = extension(path);
    let ext = ext.as_str();
    if IMAGE_EXT.contains(&ext) {
        "image"
    } else if VIDEO_EXT.contains(&ext) {
        "video"
    } else if AUDIO_EXT.contains(&ext) {
        "audio"
    } else if DOC_EXT.contains(&ext) {
        "document"
    } else if ARCHIVE_EXT.contains(&ext) {
        "archive"
    } else {
        "file"
    }
}

fn wide_ext(path: &str) -> bool {
    category_of(path) != "file"
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    /// Caminho; nos apps da Loja, o AppID.
    pub path: String,
    /// app | uwp | folder | file
    pub kind: String,
    /// Nome em minúsculas (busca).
    pub key: String,
    pub is_project: bool,
    pub branch: String,
}

impl Entry {
    pub fn new(name: &str, path: &str, kind: &str) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
            kind: kind.into(),
            key: name.to_lowercase(),
            is_project: false,
            branch: String::new(),
        }
    }

    pub fn is_folder(&self) -> bool {
        self.kind == "folder"
    }

    /// folder, app, image, video, audio, document, archive ou file.
    pub fn category(&self) -> &'static str {
        match self.kind.as_str() {
            "file" => category_of(&self.path),
            "app" | "uwp" => "app",
            "folder" => "folder",
            _ => "file",
        }
    }
}

const FILTER_PREFIXES: [(&str, &str); 26] = [
    ("/p ", "folder"),
    ("pasta:", "folder"),
    ("pastas:", "folder"),
    ("/i ", "image"),
    ("img:", "image"),
    ("imagem:", "image"),
    ("imagens:", "image"),
    ("foto:", "image"),
    ("fotos:", "image"),
    ("/v ", "video"),
    ("video:", "video"),
    ("vídeo:", "video"),
    ("videos:", "video"),
    ("vídeos:", "video"),
    ("/m ", "audio"),
    ("musica:", "audio"),
    ("música:", "audio"),
    ("musicas:", "audio"),
    ("músicas:", "audio"),
    ("audio:", "audio"),
    ("áudio:", "audio"),
    ("/d ", "document"),
    ("doc:", "document"),
    ("docs:", "document"),
    ("documento:", "document"),
    ("documentos:", "document"),
];

/// "img: praia" -> ("praia", "image"); "/p projetos" -> ("projetos", "folder"); sem filtro: "".
pub fn parse_filter(text: &str) -> (String, &'static str) {
    let stripped = text.trim();
    let lowered = stripped.to_lowercase() + " ";
    for (prefix, kind) in FILTER_PREFIXES {
        if lowered.starts_with(prefix) {
            // o prefixo é ASCII ou tem acento só em letras de 2 bytes; corta pelo número de chars
            let n = prefix.chars().count();
            let rest: String = stripped.chars().skip(n).collect();
            return (rest.trim().to_string(), kind);
        }
    }
    (stripped.to_string(), "")
}

fn kind_bonus(kind: &str) -> f64 {
    match kind {
        "app" | "uwp" => 25.0,
        "folder" => 8.0,
        _ => 0.0,
    }
}

fn char_len(s: &str) -> f64 {
    s.chars().count() as f64
}

/// Primeira letra de cada palavra, separando também CamelCase: "League of Legends" -> "lol",
/// "PowerShell" -> "ps", "Grand Theft Auto V" -> "gtav". Mesmo resultado da regex
/// `[A-Z]+(?![a-z])|[A-Z]?[a-zà-ÿ]+|\d+` da versão em Python.
pub fn initials(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let upper = |c: char| c.is_ascii_uppercase();
    let lower = |c: char| c.is_ascii_lowercase() || ('\u{e0}'..='\u{ff}').contains(&c);
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        // 1) [A-Z]+(?![a-z])
        let mut run = 0;
        while i + run < chars.len() && upper(chars[i + run]) {
            run += 1;
        }
        let mut matched = 0;
        let mut len = run;
        while len > 0 {
            let next = chars.get(i + len).copied();
            if !next.is_some_and(|c| c.is_ascii_lowercase()) {
                matched = len;
                break;
            }
            len -= 1;
        }
        if matched == 0 {
            // 2) [A-Z]?[a-zà-ÿ]+
            let start = if upper(chars[i]) { 1 } else { 0 };
            let mut j = i + start;
            while j < chars.len() && lower(chars[j]) {
                j += 1;
            }
            if j > i + start {
                matched = j - i;
            } else if chars[i].is_ascii_digit() {
                // 3) \d+
                let mut j = i;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                matched = j - i;
            }
        }
        if matched > 0 {
            out.extend(chars[i].to_lowercase());
            i += matched;
        } else {
            i += 1;
        }
    }
    out
}

fn is_subsequence(query: &str, text: &str) -> bool {
    let mut it = text.chars();
    query.chars().all(|q| it.any(|c| c == q))
}

/// Abreviações dos apps: apelidos (vava, zap), iniciais (lol, vsc) e letras na ordem (vlrnt).
pub fn nickname_score(name: &str, query: &str) -> Option<f64> {
    let query = query.trim().to_lowercase();
    if query.chars().count() < 2 {
        return None;
    }
    let key = name.to_lowercase();
    if alias_targets(&query).iter().any(|t| key.contains(t)) {
        return Some(90.0);
    }
    let letters = initials(name);
    if letters.chars().count() >= 2 {
        if letters == query {
            return Some(70.0);
        }
        if letters.starts_with(&query) {
            return Some(55.0);
        }
    }
    let compact: String = query.chars().filter(|c| *c != ' ').collect();
    if compact.chars().count() >= 3 && key.chars().next() == compact.chars().next() && is_subsequence(&compact, &key) {
        return Some(20.0);
    }
    None
}

pub fn score_key(name: &str, kind: &str, query: &str, words: &[&str]) -> Option<f64> {
    let mut value = if name == query {
        100.0
    } else if name.starts_with(query) {
        80.0
    } else if name.replace(['-', '_'], " ").split_whitespace().any(|p| p.starts_with(query)) {
        60.0
    } else if name.contains(query) {
        40.0
    } else if words.len() > 1 && words.iter().all(|w| name.contains(w)) {
        30.0
    } else {
        return None;
    };
    if kind == "file" && stem(name) == query {
        value = f64::max(value, 95.0);
    }
    Some(value + kind_bonus(kind) - char_len(name) / 100.0)
}

pub fn score(item: &Entry, query: &str, words: &[&str]) -> Option<f64> {
    let mut value = score_key(&item.key, &item.kind, query, words);
    if (item.kind == "app" || item.kind == "uwp")
        && let Some(nick) = nickname_score(&item.name, query) {
            let nick = nick + kind_bonus(&item.kind) - char_len(&item.key) / 100.0;
            value = Some(value.map_or(nick, |v| v.max(nick)));
        }
    value
}

fn matches_filter(item: &Entry, kind_filter: &str) -> bool {
    match kind_filter {
        "" => true,
        "folder" => item.is_folder(),
        other => item.kind == "file" && category_of(&item.path) == other,
    }
}

fn sort_ranked<T>(ranked: &mut [(f64, T)], key: impl Fn(&T) -> &str) {
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| key(&a.1).cmp(key(&b.1))));
}

/// Busca numa lista (apps e listas pequenas).
pub fn search<'a>(items: &'a [Entry], text: &str, limit: usize, kind_filter: &str) -> Vec<&'a Entry> {
    let query = text.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let first = words[0];
    let mut ranked: Vec<(f64, &Entry)> = Vec::new();
    for item in items {
        if !item.key.contains(first) && item.kind != "app" && item.kind != "uwp" {
            continue;
        }
        if !matches_filter(item, kind_filter) {
            continue;
        }
        if let Some(v) = score(item, &query, &words) {
            ranked.push((v, item));
        }
    }
    sort_ranked(&mut ranked, |e| e.key.as_str());
    ranked.into_iter().take(limit).map(|(_, e)| e).collect()
}

/// Pastas e arquivos em listas paralelas + o texto único para buscar.
#[derive(Default, Clone)]
pub struct FileIndex {
    pub paths: Vec<String>,
    pub keys: Vec<String>,
    pub folder: Vec<bool>,
    /// índice -> branch (pastas com .git)
    pub projects: HashMap<usize, String>,
    /// itens antes deste índice vieram das pastas do usuário
    pub priority_until: usize,
    blob: String,
    offsets: Vec<usize>,
}

impl FileIndex {
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn add(&mut self, path: String, name: &str, is_folder: bool) -> usize {
        let index = self.paths.len();
        self.paths.push(path);
        self.keys.push(name.to_lowercase().replace('\n', " "));
        self.folder.push(is_folder);
        self.blob.clear();
        index
    }

    pub fn count(&self, folders: bool) -> usize {
        self.folder.iter().filter(|f| **f == folders).count()
    }

    /// Monta o texto de busca (uma vez, no fim da varredura).
    pub fn finish(&mut self) {
        let mut blob = String::with_capacity(self.keys.iter().map(|k| k.len() + 1).sum());
        let mut offsets = Vec::with_capacity(self.keys.len());
        for key in &self.keys {
            offsets.push(blob.len());
            blob.push_str(key);
            blob.push('\n');
        }
        self.blob = blob;
        self.offsets = offsets;
    }

    pub fn entry(&self, index: usize) -> Entry {
        let path = &self.paths[index];
        let trimmed = path.trim_end_matches(['\\', '/']);
        let name = trimmed.rsplit(['\\', '/']).next().filter(|n| !n.is_empty()).unwrap_or(path);
        let branch = self.projects.get(&index);
        Entry {
            name: name.into(),
            path: path.clone(),
            kind: if self.folder[index] { "folder" } else { "file" }.into(),
            key: self.keys[index].clone(),
            is_project: branch.is_some(),
            branch: branch.cloned().unwrap_or_default(),
        }
    }

    pub fn project_entries(&self) -> Vec<Entry> {
        let mut ids: Vec<usize> = self.projects.keys().copied().collect();
        ids.sort_unstable();
        ids.into_iter().map(|i| self.entry(i)).collect()
    }

    fn index_at(&self, byte: usize) -> usize {
        match self.offsets.binary_search(&byte) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    /// Índices cujo nome contém `word`: primeiro os que começam com ele, depois o resto.
    pub fn candidates(&mut self, word: &str) -> Vec<usize> {
        if self.keys.is_empty() || word.is_empty() {
            return Vec::new();
        }
        if self.blob.is_empty() {
            self.finish();
        }
        self.candidates_ready(word)
    }

    /// Como `candidates`, para um índice já finalizado (`finish`).
    pub fn candidates_ready(&self, word: &str) -> Vec<usize> {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        if self.blob.is_empty() || word.is_empty() {
            return found;
        }
        if self.blob.starts_with(word) {
            found.push(0);
            seen.insert(0);
        }
        let needle = format!("\n{word}");
        for (pos, _) in self.blob.match_indices(&needle) {
            if found.len() >= MAX_CANDIDATES {
                break;
            }
            let index = self.index_at(pos + 1);
            if seen.insert(index) {
                found.push(index);
            }
        }
        let mut start = 0;
        while found.len() < MAX_CANDIDATES {
            let Some(rel) = self.blob[start..].find(word) else { break };
            let pos = start + rel;
            let index = self.index_at(pos);
            if seen.insert(index) {
                found.push(index);
            }
            let next = self.offsets.get(index + 1).copied().unwrap_or(self.blob.len());
            start = (pos + 1).max(next);
            // avança até uma fronteira de char válida
            while start < self.blob.len() && !self.blob.is_char_boundary(start) {
                start += 1;
            }
        }
        found
    }

    /// Mesma pontuação de `search`, sobre o índice (centenas de milhares de itens).
    pub fn search(&self, text: &str, limit: usize, kind_filter: &str) -> Vec<Entry> {
        let query = text.trim().to_lowercase();
        if query.is_empty() || self.is_empty() {
            return Vec::new();
        }
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut ranked: Vec<(f64, usize)> = Vec::new();
        for i in self.candidates_ready(words[0]) {
            let is_folder = self.folder[i];
            if kind_filter == "folder" && !is_folder {
                continue;
            }
            if !kind_filter.is_empty() && kind_filter != "folder" && (is_folder || category_of(&self.keys[i]) != kind_filter) {
                continue;
            }
            if let Some(mut v) = score_key(&self.keys[i], if is_folder { "folder" } else { "file" }, &query, &words) {
                if self.projects.contains_key(&i) {
                    v += 4.0;
                }
                if i < self.priority_until {
                    v += 6.0;
                }
                ranked.push((v, i));
            }
        }
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| self.keys[a.1].cmp(&self.keys[b.1]))
        });
        ranked.into_iter().take(limit).map(|(_, i)| self.entry(i)).collect()
    }
}

/// Lê a branch atual (ou hash curto em detached HEAD) a partir de .git/HEAD.
/// Pastas do menu Iniciar (do usuário e de todos).
pub fn start_menu_dirs() -> Vec<PathBuf> {
    ["APPDATA", "PROGRAMDATA"]
        .iter()
        .filter_map(|v| std::env::var_os(v))
        .map(|base| PathBuf::from(base).join("Microsoft").join("Windows").join("Start Menu").join("Programs"))
        .collect()
}

fn skip_app(name: &str) -> bool {
    let lowered = name.to_lowercase();
    SKIP_APPS.iter().any(|w| lowered.contains(w))
}

/// Atalhos (.lnk, .appref-ms) do menu Iniciar, sem repetir nome nem desinstaladores.
pub fn scan_apps(dirs: &[PathBuf]) -> Vec<Entry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = dirs.iter().filter(|d| d.is_dir()).cloned().collect();
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        let mut items: Vec<_> = read.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for item in items {
            let path = item.path();
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path);
                continue;
            }
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ext != "lnk" && ext != "appref-ms" {
                continue;
            }
            let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if name.is_empty() || skip_app(&name) || !seen.insert(name.to_lowercase()) {
                continue;
            }
            out.push(Entry::new(&name, &path.to_string_lossy(), "app"));
        }
    }
    out
}

/// Apps da pasta Aplicativos (Loja e os sem atalho, como o Explorador): os que já vieram por
/// atalho, links da web e desinstaladores ficam de fora.
pub fn store_entries(rows: &[(String, String)], known: &HashSet<String>) -> Vec<Entry> {
    let mut seen = known.clone();
    let mut out = Vec::new();
    for (name, app_id) in rows {
        let (name, app_id) = (name.trim(), app_id.trim());
        let lowered = name.to_lowercase();
        let id = app_id.to_lowercase();
        if name.is_empty() || app_id.is_empty() || seen.contains(&lowered) || id.starts_with("http:") || id.starts_with("https:") || skip_app(name) {
            continue;
        }
        seen.insert(lowered);
        out.push(Entry::new(name, app_id, "uwp"));
    }
    out
}

pub fn read_git_branch(folder: &Path) -> String {
    let git = folder.join(".git");
    let git_dir = if git.is_file() {
        let Ok(raw) = std::fs::read_to_string(&git) else { return String::new() };
        let raw = raw.trim();
        let Some(target) = raw.strip_prefix("gitdir:").or_else(|| raw.strip_prefix("GITDIR:")) else {
            return String::new();
        };
        let target = PathBuf::from(target.trim());
        if target.is_absolute() { target } else { folder.join(target) }
    } else if git.is_dir() {
        git
    } else {
        return String::new();
    };
    let Ok(head) = std::fs::read_to_string(git_dir.join("HEAD")) else { return String::new() };
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        return reference
            .strip_prefix("refs/heads/")
            .map(str::to_string)
            .unwrap_or_else(|| reference.rsplit('/').next().unwrap_or("").to_string());
    }
    head.chars().take(7).collect()
}

/// Quanto de cada raiz entra: todos os arquivos, só mídia/documentos, ou nenhum.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Files {
    All,
    Media,
    None,
}

#[derive(Clone, Debug)]
pub struct Root {
    pub path: PathBuf,
    pub depth: u32,
    pub all_files: bool,
}

pub const DEEP: u32 = 64;

/// Onde procurar, do mais importante para o menos: pastas do usuário com todos os arquivos; o resto
/// dos discos com todas as pastas e só os arquivos de mídia/documentos.
pub fn file_roots(home: &Path, drives: &[PathBuf]) -> Vec<Root> {
    let mut roots: Vec<Root> = ["Desktop", "Downloads", "Documents", "Pictures", "Videos", "Music"]
        .iter()
        .map(|d| Root { path: home.join(d), depth: DEEP, all_files: true })
        .collect();
    if let Some(onedrive) = std::env::var_os("OneDrive") {
        roots.push(Root { path: PathBuf::from(onedrive), depth: DEEP, all_files: true });
    }
    roots.push(Root { path: home.to_path_buf(), depth: DEEP, all_files: false });
    for drive in drives {
        roots.push(Root { path: drive.clone(), depth: DEEP, all_files: false });
    }
    roots
}

/// Varre em largura (pastas rasas primeiro). Cada pasta é lida uma vez só (as raízes se sobrepõem).
pub fn scan_index(roots: &[Root], folder_limit: usize, file_limit: usize, budget: Duration) -> FileIndex {
    let started = Instant::now();
    let mut index = FileIndex::default();
    let (mut folders, mut files) = (0usize, 0usize);
    let mut scanned: HashSet<String> = HashSet::new();
    let mut priority_open = true;
    'roots: for root in roots {
        let root_mode = if root.all_files { Files::All } else { Files::Media };
        let mut queue: VecDeque<(PathBuf, u32, Option<usize>, Files)> = VecDeque::new();
        queue.push_back((root.path.clone(), root.depth, None, root_mode));
        while let Some((folder, level, own, mode)) = queue.pop_front() {
            let marker = folder.to_string_lossy().to_lowercase();
            if !scanned.insert(marker) {
                continue;
            }
            if (folders >= folder_limit && files >= file_limit) || started.elapsed() > budget {
                break 'roots;
            }
            let Ok(read) = std::fs::read_dir(&folder) else { continue };
            let children: Vec<std::fs::DirEntry> = read.flatten().collect();
            if let Some(own) = own
                && !index.projects.contains_key(&own) && children.iter().any(|c| c.file_name().eq_ignore_ascii_case(".git")) {
                    index.projects.insert(own, read_git_branch(&folder));
                }
            for child in children {
                let Ok(ft) = child.file_type() else { continue };
                let name = child.file_name().to_string_lossy().into_owned();
                let path = child.path();
                if ft.is_dir() {
                    if skip_dir(&name) {
                        continue;
                    }
                    let mut child_index = None;
                    if folders < folder_limit {
                        child_index = Some(index.add(path.to_string_lossy().into_owned(), &name, true));
                        folders += 1;
                    }
                    let (mut next_level, mut next_mode) = (level.saturating_sub(1), mode);
                    if let Some(limit) = shallow_depth(&name) {
                        next_level = next_level.min(limit);
                        next_mode = Files::None;
                    }
                    if next_level >= 1 && !scanned.contains(&path.to_string_lossy().to_lowercase()) {
                        queue.push_back((path, next_level, child_index, next_mode));
                    }
                } else if files < file_limit {
                    match mode {
                        Files::None => continue,
                        Files::Media if !wide_ext(&name) => continue,
                        _ => {}
                    }
                    index.add(path.to_string_lossy().into_owned(), &name, false);
                    files += 1;
                }
            }
        }
        if root.all_files && priority_open {
            index.priority_until = index.len();
        } else {
            priority_open = false;
        }
    }
    index.finish();
    index
}

/// Apps + arquivos juntos, como a busca do Ventude mostra (apps pela lista, o resto pelo índice).
pub fn merged_search(apps: &[Entry], index: &FileIndex, text: &str, limit: usize) -> Vec<Entry> {
    let (query, kind_filter) = parse_filter(text);
    if !kind_filter.is_empty() {
        return index.search(&query, limit, kind_filter);
    }
    let lowered = query.to_lowercase();
    let words: Vec<&str> = lowered.split_whitespace().collect();
    let mut merged: Vec<(f64, usize, Entry)> = Vec::new();
    for (n, e) in search(apps, &query, limit, "").into_iter().enumerate() {
        merged.push((score(e, &lowered, &words).unwrap_or(0.0), n, e.clone()));
    }
    for (n, e) in index.search(&query, limit * 2, "").into_iter().enumerate() {
        let bonus = if e.is_project { 4.0 } else { 0.0 };
        merged.push((score(&e, &lowered, &words).unwrap_or(0.0) + bonus, 100 + n, e));
    }
    merged.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    merged.into_iter().take(limit).map(|(_, _, e)| e).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_and_nicknames() {
        assert_eq!(initials("League of Legends"), "lol");
        assert_eq!(initials("PowerShell"), "ps");
        assert_eq!(initials("Grand Theft Auto V"), "gtav");
        assert_eq!(initials("Visual Studio Code"), "vsc");
        assert_eq!(initials("XMLHttp Tool 2"), "xht2");
        assert_eq!(nickname_score("VALORANT", "vava"), Some(90.0));
        assert_eq!(nickname_score("Visual Studio Code", "vsc"), Some(70.0));
        assert_eq!(nickname_score("VALORANT", "vlrnt"), Some(20.0));
        assert_eq!(nickname_score("VALORANT", "v"), None);
    }

    #[test]
    fn scoring_matches_python() {
        let apps = vec![
            Entry::new("League of Legends", r"C:\lol.lnk", "app"),
            Entry::new("Lollipop", r"C:\pop.lnk", "app"),
            Entry::new("Claude", "Claude_pzs8sxrjxfjjc!Claude", "uwp"),
        ];
        let found = search(&apps, "lol", 5, "");
        assert_eq!(found[0].name, "League of Legends");
        assert_eq!(search(&apps, "CLAUDE", 5, "")[0].kind, "uwp");
        assert_eq!(score_key("foto.jpg", "file", "foto", &["foto"]), Some(95.0 - 0.08));
        assert_eq!(parse_filter("img: praia"), ("praia".into(), "image"));
        assert_eq!(parse_filter("/p projetos"), ("projetos".into(), "folder"));
        assert_eq!(parse_filter("música: rock"), ("rock".into(), "audio"));
        assert_eq!(parse_filter("youtube"), ("youtube".into(), ""));
        assert_eq!(category_of(r"C:\a\B.JPG"), "image");
        assert_eq!(stem(".bashrc"), ".bashrc");
        assert_eq!(stem("a.tar.gz"), "a.tar");
    }

    #[test]
    fn index_scan_and_search() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Projetos/ventude/.git")).unwrap();
        std::fs::write(root.join("Projetos/ventude/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(root.join("Projetos/node_modules/lixo")).unwrap();
        std::fs::write(root.join("Projetos/praia.jpg"), b"").unwrap();
        std::fs::write(root.join("Projetos/notas.bin"), b"").unwrap();
        let roots = [Root { path: root.to_path_buf(), depth: DEEP, all_files: false }];
        let index = scan_index(&roots, 100, 100, SCAN_BUDGET);
        assert!(index.keys.iter().all(|k| k != "node_modules"));
        assert!(index.keys.contains(&"praia.jpg".to_string()));
        assert!(!index.keys.contains(&"notas.bin".to_string()), "fora das pastas do usuário só mídia");
        let found = index.search("ventude", 5, "");
        assert_eq!(found[0].branch, "main");
        assert!(found[0].is_project);
        assert_eq!(index.search("praia", 5, "image")[0].name, "praia.jpg");
        assert!(index.search("praia", 5, "folder").is_empty());
    }
}
