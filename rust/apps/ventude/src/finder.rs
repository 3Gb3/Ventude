//! Índice da busca em segundo plano: os apps (atalhos do Menu Iniciar + pasta Aplicativos) e os
//! arquivos/pastas dos discos. Cada busca roda numa thread própria e só a última vale. Porta de
//! `services/indexer.py`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ventude_core::search::{self, Entry, FileIndex};

const FOLDER_LIMIT: usize = 200_000;
const FILE_LIMIT: usize = 200_000;
const SCAN_BUDGET: Duration = Duration::from_secs(150);
const RESCAN_EVERY: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
struct Data {
    apps: Vec<Entry>,
    index: Option<Arc<FileIndex>>,
}

struct Query {
    seq: u64,
    text: String,
    limit: usize,
}

#[derive(Clone)]
pub struct Finder {
    data: Arc<Mutex<Data>>,
    queries: Sender<Query>,
    rescan: Sender<()>,
}

fn lock(data: &Mutex<Data>) -> std::sync::MutexGuard<'_, Data> {
    data.lock().unwrap_or_else(|e| e.into_inner())
}

fn scan_all_apps() -> Vec<Entry> {
    let mut apps = search::scan_apps(&search::start_menu_dirs());
    let known: HashSet<String> = apps.iter().map(|e| e.key.clone()).collect();
    let rows = {
        let _com = ventude_win::com::ComApartment::sta();
        ventude_win::folders::apps_folder()
    };
    apps.extend(search::store_entries(&rows, &known));
    apps.sort_by(|a, b| a.key.cmp(&b.key));
    apps
}

fn scan_files() -> FileIndex {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    let drives: Vec<PathBuf> =
        ventude_win::folders::drives().into_iter().filter(|d| d.kind == "fixed").map(|d| PathBuf::from(d.root)).collect();
    search::scan_index(&search::file_roots(&home, &drives), FOLDER_LIMIT, FILE_LIMIT, SCAN_BUDGET)
}

impl Finder {
    /// `on_result(seq, entradas)` é chamado na thread da busca.
    pub fn spawn(index_files: bool, on_result: impl Fn(u64, Vec<Entry>) + Send + 'static) -> Self {
        let data = Arc::new(Mutex::new(Data::default()));
        let (queries, rx) = channel::<Query>();
        let (rescan, rescan_rx) = channel::<()>();
        let indexer = data.clone();
        thread::Builder::new()
            .name("ventude-indice".into())
            .spawn(move || {
                let mut files = index_files;
                loop {
                    let apps = scan_all_apps();
                    log::info!("busca: {} apps", apps.len());
                    lock(&indexer).apps = apps;
                    if files {
                        let started = std::time::Instant::now();
                        let index = scan_files();
                        log::info!("busca: {} itens indexados em {:.1?}", index.len(), started.elapsed());
                        lock(&indexer).index = Some(Arc::new(index));
                    }
                    // Pedido (abrir "Todos os apps"): só os apps. Passou o tempo: tudo de novo.
                    files = match rescan_rx.recv_timeout(RESCAN_EVERY) {
                        Ok(()) => false,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => index_files,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    };
                    while rescan_rx.try_recv().is_ok() {}
                }
            })
            .expect("thread do índice");
        let searcher = data.clone();
        thread::Builder::new()
            .name("ventude-busca".into())
            .spawn(move || search_loop(rx, searcher, on_result))
            .expect("thread da busca");
        Self { data, queries, rescan }
    }

    pub fn query(&self, seq: u64, text: &str, limit: usize) {
        let _ = self.queries.send(Query { seq, text: text.into(), limit });
    }

    /// Varre os apps de novo (um app foi instalado, por exemplo).
    pub fn rescan(&self) {
        let _ = self.rescan.send(());
    }

    pub fn apps(&self) -> Vec<Entry> {
        lock(&self.data).apps.clone()
    }

    pub fn ready(&self) -> bool {
        !lock(&self.data).apps.is_empty()
    }

    /// App instalado com esse nome (para consertar um fixado cujo atalho sumiu).
    pub fn find_app(&self, label: &str) -> Option<Entry> {
        let wanted = label.trim().to_lowercase();
        if wanted.is_empty() {
            return None;
        }
        let data = lock(&self.data);
        data.apps.iter().find(|e| e.key == wanted).cloned().or_else(|| {
            search::search(&data.apps, label, 1, "").into_iter().next().filter(|e| e.key.starts_with(&wanted)).cloned()
        })
    }
}

fn search_loop(rx: Receiver<Query>, data: Arc<Mutex<Data>>, on_result: impl Fn(u64, Vec<Entry>)) {
    while let Ok(mut query) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            query = newer; // só a última busca importa
        }
        let (apps, index) = {
            let d = lock(&data);
            (d.apps.clone(), d.index.clone())
        };
        let found = match index {
            Some(index) => search::merged_search(&apps, &index, &query.text, query.limit),
            None => {
                let (text, kind) = search::parse_filter(&query.text);
                if kind.is_empty() || kind == "app" {
                    search::search(&apps, &text, query.limit, "").into_iter().cloned().collect()
                } else {
                    Vec::new()
                }
            }
        };
        on_result(query.seq, found);
    }
}
