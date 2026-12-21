//! O que há numa pasta: leitura (numa thread), ordem do Explorer, filtro e busca em subpastas.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const READONLY: u32 = 0x1;
pub const HIDDEN: u32 = 0x2;
pub const SYSTEM: u32 = 0x4;
pub const DIRECTORY: u32 = 0x10;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: f64,
    pub created: f64,
    pub attrs: u32,
    /// Extensão em minúsculas, sem ponto.
    pub ext: String,
    /// "Documento de Texto", "Pasta de arquivos"... (coluna Tipo do Explorer).
    pub kind: String,
    /// Pasta onde está (busca e recentes).
    pub location: String,
    /// Nome em UTF-16 terminado em zero, para ordenar como o Explorer.
    pub wide: Vec<u16>,
    /// Nome sem acentos e em minúsculas, para filtrar.
    pub folded: String,
}

fn secs(t: io::Result<SystemTime>) -> f64 {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Minúsculas sem acento ("Ação" -> "acao").
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

impl Entry {
    pub fn new(path: &Path, md: &fs::Metadata, with_location: bool) -> Self {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned());
        let attrs = md.file_attributes();
        let is_dir = md.is_dir() || attrs & DIRECTORY != 0;
        let ext = if is_dir {
            String::new()
        } else {
            Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
        };
        let kind = ventude_win::launch::type_name(&name, is_dir);
        let location = if with_location {
            path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            String::new()
        };
        Self {
            wide: name.encode_utf16().chain(std::iter::once(0)).collect(),
            folded: fold(&name),
            path: path.to_string_lossy().into_owned(),
            size: if is_dir { 0 } else { md.len() },
            modified: secs(md.modified()),
            created: secs(md.created()),
            name,
            is_dir,
            attrs,
            ext,
            kind,
            location,
        }
    }

    /// Item que não está no disco (pasta privativa): nome, caminho de mentira e os dados do índice.
    pub fn virtual_item(name: &str, path: String, is_dir: bool, size: u64, modified: f64, created: f64) -> Self {
        let ext = if is_dir {
            String::new()
        } else {
            Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
        };
        Self {
            wide: name.encode_utf16().chain(std::iter::once(0)).collect(),
            folded: fold(name),
            kind: ventude_win::launch::type_name(name, is_dir),
            name: name.to_string(),
            path,
            is_dir,
            size: if is_dir { 0 } else { size },
            modified,
            created,
            attrs: if is_dir { DIRECTORY } else { 0 },
            ext,
            location: String::new(),
        }
    }

    pub fn hidden(&self) -> bool {
        self.attrs & HIDDEN != 0
    }

    /// Arquivos protegidos do sistema (ocultos e de sistema): o Explorer também não mostra.
    pub fn protected(&self) -> bool {
        self.attrs & HIDDEN != 0 && self.attrs & SYSTEM != 0
    }

    pub fn stem_len(&self) -> usize {
        if self.is_dir {
            return self.name.len();
        }
        match self.name.rfind('.') {
            Some(i) if i > 0 => i,
            _ => self.name.len(),
        }
    }
}

pub fn describe(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "Esta pasta não existe mais.".into(),
        io::ErrorKind::PermissionDenied => "Sem permissão para abrir esta pasta.".into(),
        _ => e.to_string(),
    }
}

/// Tudo o que há na pasta (menos os arquivos protegidos do sistema).
pub fn list_dir(dir: &str) -> Result<Vec<Entry>, String> {
    let read = fs::read_dir(dir).map_err(|e| describe(&e))?;
    let mut out = Vec::new();
    for item in read.flatten() {
        // No Windows os metadados vêm junto com a listagem (FindNextFile): sem chamadas extras.
        let Ok(md) = item.metadata() else { continue };
        let entry = Entry::new(&item.path(), &md, false);
        if !entry.protected() {
            out.push(entry);
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Kind,
    Size,
}

impl SortKey {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Modified,
            2 => Self::Kind,
            3 => Self::Size,
            _ => Self::Name,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Name => 0,
            Self::Modified => 1,
            Self::Kind => 2,
            Self::Size => 3,
        }
    }
}

/// Pastas primeiro (como no Explorer, nas duas direções); nomes em ordem natural.
pub fn sort(entries: &[Entry], view: &mut [usize], key: SortKey, desc: bool) {
    use std::cmp::Ordering as O;
    let by_name = |a: &Entry, b: &Entry| ventude_win::launch::compare_logical_w(&a.wide, &b.wide);
    view.sort_by(|&ia, &ib| {
        let (a, b) = (&entries[ia], &entries[ib]);
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let order = match key {
                SortKey::Name => by_name(a, b),
                SortKey::Modified => a.modified.partial_cmp(&b.modified).unwrap_or(O::Equal).then_with(|| by_name(a, b)),
                SortKey::Kind => a.kind.to_lowercase().cmp(&b.kind.to_lowercase()).then_with(|| by_name(a, b)),
                SortKey::Size => a.size.cmp(&b.size).then_with(|| by_name(a, b)),
            };
            if desc { order.reverse() } else { order }
        })
    });
}

/// Todas as palavras da busca aparecem no nome.
pub fn matches(entry: &Entry, words: &[String]) -> bool {
    words.iter().all(|w| entry.folded.contains(w.as_str()))
}

pub fn words(query: &str) -> Vec<String> {
    fold(query).split_whitespace().map(str::to_string).collect()
}

pub const SEARCH_LIMIT: usize = 2000;

/// Busca nas subpastas (em largura: o que está mais perto aparece antes), entregando aos poucos.
/// Para quando `cancel` deixa de ser `generation`, ao chegar no limite ou depois de 30 s.
pub fn search_tree(
    root: &str,
    query: &str,
    show_hidden: bool,
    cancel: Arc<AtomicU64>,
    generation: u64,
    mut emit: impl FnMut(Vec<Entry>, bool),
) {
    let words = words(query);
    if words.is_empty() {
        emit(Vec::new(), true);
        return;
    }
    let started = Instant::now();
    let mut queue = VecDeque::from([root.to_string()]);
    let mut batch = Vec::new();
    let mut last_emit = Instant::now();
    let mut found = 0usize;
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) != generation || found >= SEARCH_LIMIT || started.elapsed() > Duration::from_secs(30) {
            break;
        }
        let Ok(read) = fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let Ok(md) = item.metadata() else { continue };
            let attrs = md.file_attributes();
            if attrs & HIDDEN != 0 && (attrs & SYSTEM != 0 || !show_hidden) {
                continue;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            let is_dir = md.is_dir();
            if is_dir && !ventude_core::search::skip_dir(&name) && attrs & 0x400 == 0 {
                queue.push_back(item.path().to_string_lossy().into_owned());
            }
            let folded = fold(&name);
            if words.iter().all(|w| folded.contains(w.as_str())) {
                batch.push(Entry::new(&item.path(), &md, true));
                found += 1;
            }
        }
        if !batch.is_empty() && (batch.len() >= 64 || last_emit.elapsed() > Duration::from_millis(150)) {
            emit(std::mem::take(&mut batch), false);
            last_emit = Instant::now();
        }
    }
    emit(batch, true);
}

/// Arquivos recentes do Windows (atalhos da pasta Recentes), do mais novo para o mais velho.
/// Precisa de COM na thread (resolve os atalhos).
pub fn recent_files(limit: usize) -> Vec<Entry> {
    let Some(dir) = ventude_win::folders::recent_dir() else { return Vec::new() };
    let Ok(read) = fs::read_dir(&dir) else { return Vec::new() };
    let mut links: Vec<(f64, std::path::PathBuf)> = read
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| e.metadata().ok().map(|m| (secs(m.modified()), e.path())))
        .collect();
    links.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (used, link) in links {
        if out.len() >= limit {
            break;
        }
        let Some(target) = ventude_win::shortcut::resolve(&link.to_string_lossy()) else { continue };
        let path = Path::new(&target);
        let Ok(md) = fs::metadata(path) else { continue };
        if !seen.insert(target.to_lowercase()) {
            continue;
        }
        let mut entry = Entry::new(path, &md, true);
        // "Recentes" ordena pelo uso, não pela data do arquivo.
        entry.modified = used.max(entry.modified);
        out.push(entry);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, size: u64, modified: f64) -> Entry {
        Entry {
            name: name.into(),
            path: format!(r"C:\x\{name}"),
            is_dir,
            size,
            modified,
            wide: name.encode_utf16().chain(std::iter::once(0)).collect(),
            folded: fold(name),
            ..Default::default()
        }
    }

    #[test]
    fn explorer_order() {
        let entries = vec![
            entry("arquivo10.txt", false, 5, 3.0),
            entry("Arquivo2.txt", false, 50, 1.0),
            entry("zeta", true, 0, 2.0),
            entry("alfa", true, 0, 9.0),
        ];
        let mut view: Vec<usize> = (0..entries.len()).collect();
        sort(&entries, &mut view, SortKey::Name, false);
        let names: Vec<&str> = view.iter().map(|&i| entries[i].name.as_str()).collect();
        assert_eq!(names, ["alfa", "zeta", "Arquivo2.txt", "arquivo10.txt"]);
        sort(&entries, &mut view, SortKey::Name, true);
        let names: Vec<&str> = view.iter().map(|&i| entries[i].name.as_str()).collect();
        assert_eq!(names, ["zeta", "alfa", "arquivo10.txt", "Arquivo2.txt"]);
        sort(&entries, &mut view, SortKey::Size, true);
        assert_eq!(entries[view[2]].name, "Arquivo2.txt");
        sort(&entries, &mut view, SortKey::Modified, true);
        assert_eq!(entries[view[0]].name, "alfa");
        assert_eq!(entries[view[2]].name, "arquivo10.txt");
    }

    #[test]
    fn filter_without_accents() {
        let e = entry("Relatório de Ação.pdf", false, 1, 1.0);
        assert!(matches(&e, &words("relatorio acao")));
        assert!(matches(&e, &words("AÇÃO")));
        assert!(!matches(&e, &words("acao xyz")));
        assert_eq!(e.stem_len(), "Relatório de Ação".len());
    }

    #[test]
    fn lists_and_searches_real_folders() {
        let dir = std::env::temp_dir().join(format!("ventude-list-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub").join("fundo")).unwrap();
        fs::write(dir.join("um.txt"), b"1").unwrap();
        fs::write(dir.join("sub").join("fundo").join("Relatório.md"), b"2").unwrap();
        let listed = list_dir(&dir.to_string_lossy()).unwrap();
        assert_eq!(listed.len(), 2);
        let mut found = Vec::new();
        let cancel = Arc::new(AtomicU64::new(1));
        search_tree(&dir.to_string_lossy(), "relatorio", false, cancel, 1, |batch, _| found.extend(batch));
        assert_eq!(found.len(), 1);
        assert!(found[0].location.ends_with("fundo"));
        assert!(list_dir(&dir.join("nada").to_string_lossy()).is_err());
        let _ = fs::remove_dir_all(dir);
    }
}
