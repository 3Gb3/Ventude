//! Pasta privativa: arquivos cifrados com uma senha, em `%APPDATA%\Ventude\privado`.
//!
//! - A senha vira uma chave pelo Argon2id (lento de propósito: chutar senhas fica caro) e essa chave
//!   só serve para abrir a **chave mestra** aleatória, guardada cifrada em `cofre.json`. Trocar a
//!   senha regrava só essa parte; os arquivos não precisam ser cifrados de novo.
//! - Cada arquivo vira `dados/<id>` com AES-256-GCM em blocos de 1 MiB (arquivos grandes não vão
//!   inteiros para a memória). O nonce de cada bloco leva o número do bloco e os dados associados
//!   levam o id e a marca de "último bloco": trocar, reordenar ou cortar blocos é detectado.
//! - Nomes, pastas, tamanhos e datas ficam no índice (`indice.bin`), também cifrado. No disco só
//!   aparecem nomes aleatórios.
//!
//! Sem a senha não há recuperação: não existe chave reserva em lugar nenhum.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use argon2::{Algorithm, Argon2, Params, Version};
use serde_json::{Value, json};
use zeroize::Zeroizing;

const HEADER: &str = "cofre.json";
const INDEX: &str = "indice.bin";
const DATA: &str = "dados";
const BLOB_MAGIC: &[u8; 4] = b"VTP1";
const INDEX_MAGIC: &[u8; 4] = b"VTI1";
const KEY_AAD: &[u8] = b"ventude-cofre-chave";
const INDEX_AAD: &[u8] = b"ventude-cofre-indice";
/// Bloco de texto claro por vez.
pub const CHUNK: usize = 1 << 20;
const TAG: usize = 16;

/// Custo do Argon2id. O padrão leva ~0,3–0,6 s num PC comum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
}

impl Cost {
    pub const DEFAULT: Cost = Cost { memory_kib: 64 * 1024, passes: 3, lanes: 1 };
}

#[derive(Debug)]
pub enum VaultError {
    WrongPassword,
    Exists,
    Missing,
    Corrupt(String),
    Invalid(String),
    Io(io::Error),
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VaultError::WrongPassword => f.write_str("Senha incorreta."),
            VaultError::Exists => f.write_str("A pasta privativa já existe."),
            VaultError::Missing => f.write_str("A pasta privativa ainda não foi criada."),
            VaultError::Corrupt(what) => write!(f, "Dados da pasta privativa danificados ({what})."),
            VaultError::Invalid(what) => f.write_str(what),
            VaultError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for VaultError {}

impl From<io::Error> for VaultError {
    fn from(e: io::Error) -> Self {
        VaultError::Io(e)
    }
}

type Res<T> = Result<T, VaultError>;

/// Um arquivo ou pasta guardado. `folder` é o caminho da pasta pai dentro da pasta privativa,
/// com `\` ("" = raiz).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Item {
    /// Arquivo em `dados/`; vazio para pastas.
    pub id: String,
    pub name: String,
    pub folder: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: f64,
    pub added: f64,
    /// Pasta de onde veio (para "Restaurar").
    pub origin: String,
}

impl Item {
    pub fn rel(&self) -> String {
        join(&self.folder, &self.name)
    }

    fn to_json(&self) -> Value {
        json!({"id": self.id, "nome": self.name, "pasta": self.folder, "dir": self.is_dir, "tamanho": self.size,
               "modificado": self.modified, "adicionado": self.added, "origem": self.origin})
    }

    fn from_json(v: &Value) -> Option<Item> {
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let item = Item {
            id: text("id"),
            name: text("nome"),
            folder: text("pasta"),
            is_dir: v.get("dir").and_then(Value::as_bool).unwrap_or(false),
            size: v.get("tamanho").and_then(Value::as_u64).unwrap_or(0),
            modified: v.get("modificado").and_then(Value::as_f64).unwrap_or(0.0),
            added: v.get("adicionado").and_then(Value::as_f64).unwrap_or(0.0),
            origin: text("origem"),
        };
        (!item.name.is_empty()).then_some(item)
    }
}

/// "a\b" + "c" -> "a\b\c".
pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}\\{name}") }
}

/// Um nome que dá para usar como arquivo no Windows (sem `\ / : * ? " < > |`, sem "." e "..").
pub fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name != "." && name != ".." && !name.chars().any(|c| r#"\/:*?"<>|"#.contains(c) || c.is_control())
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `rel` está em `folder` ou abaixo dela.
fn inside(rel: &str, folder: &str) -> bool {
    same(rel, folder) || rel.to_lowercase().starts_with(&format!("{}\\", folder.to_lowercase()))
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("gerador aleatório do sistema");
    out
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new_from_slice(key).expect("chave de 32 bytes")
}

fn seal(key: &[u8; 32], nonce: [u8; 12], msg: &[u8], aad: &[u8]) -> Res<Vec<u8>> {
    cipher(key).encrypt(&nonce.into(), Payload { msg, aad }).map_err(|_| VaultError::Corrupt("cifrar".into()))
}

fn unseal(key: &[u8; 32], nonce: [u8; 12], msg: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    cipher(key).decrypt(&nonce.into(), Payload { msg, aad }).ok()
}

fn derive(password: &str, salt: &[u8], cost: Cost) -> Res<Zeroizing<[u8; 32]>> {
    let params = Params::new(cost.memory_kib, cost.passes, cost.lanes, Some(32)).map_err(|e| VaultError::Corrupt(e.to_string()))?;
    let mut out = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut out[..])
        .map_err(|e| VaultError::Invalid(format!("Senha inválida ({e}).")))?;
    Ok(out)
}

/// Grava por um arquivo temporário e troca (nunca deixa um arquivo pela metade).
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

fn nonce_for(prefix: &[u8; 8], counter: u32) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(prefix);
    n[8..].copy_from_slice(&counter.to_be_bytes());
    n
}

fn chunk_aad(id: &str, last: bool) -> Vec<u8> {
    let mut aad = id.as_bytes().to_vec();
    aad.push(last as u8);
    aad
}

/// Lê até `want` bytes (menos só no fim do arquivo).
fn read_full(reader: &mut impl Read, buf: &mut Vec<u8>, want: usize) -> io::Result<()> {
    buf.clear();
    buf.resize(want, 0);
    let mut filled = 0;
    while filled < want {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    buf.truncate(filled);
    Ok(())
}

// ---------------------------------------------------------------------------------- cabeçalho

struct Header {
    cost: Cost,
    salt: Vec<u8>,
    wrapped: Vec<u8>,
}

impl Header {
    fn read(dir: &Path) -> Res<Header> {
        let text = match fs::read_to_string(dir.join(HEADER)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(VaultError::Missing),
            Err(e) => return Err(e.into()),
        };
        let v: Value = serde_json::from_str(&text).map_err(|_| VaultError::Corrupt("cofre.json".into()))?;
        let num = |k: &str| v.get(k).and_then(Value::as_u64).map(|n| n as u32);
        let hex = |k: &str| v.get(k).and_then(Value::as_str).and_then(from_hex);
        let bad = || VaultError::Corrupt("cofre.json".into());
        Ok(Header {
            cost: Cost { memory_kib: num("memoria_kib").ok_or_else(bad)?, passes: num("passos").ok_or_else(bad)?, lanes: num("paralelismo").ok_or_else(bad)? },
            salt: hex("sal").ok_or_else(bad)?,
            wrapped: hex("chave").filter(|w| w.len() == 12 + 32 + TAG).ok_or_else(bad)?,
        })
    }

    fn write(&self, dir: &Path) -> Res<()> {
        let v = json!({
            "versao": 1, "kdf": "argon2id", "cifra": "aes-256-gcm",
            "memoria_kib": self.cost.memory_kib, "passos": self.cost.passes, "paralelismo": self.cost.lanes,
            "sal": to_hex(&self.salt), "chave": to_hex(&self.wrapped),
        });
        write_atomic(&dir.join(HEADER), serde_json::to_string_pretty(&v).unwrap_or_default().as_bytes())?;
        Ok(())
    }

    fn wrap(password: &str, master: &[u8; 32], cost: Cost) -> Res<Header> {
        let salt = random::<16>().to_vec();
        let kek = derive(password, &salt, cost)?;
        let nonce = random::<12>();
        let mut wrapped = nonce.to_vec();
        wrapped.extend(seal(&kek, nonce, master, KEY_AAD)?);
        Ok(Header { cost, salt, wrapped })
    }

    fn unwrap_key(&self, password: &str) -> Res<Zeroizing<[u8; 32]>> {
        let kek = derive(password, &self.salt, self.cost)?;
        let nonce: [u8; 12] = self.wrapped[..12].try_into().expect("12 bytes");
        let plain = Zeroizing::new(unseal(&kek, nonce, &self.wrapped[12..], KEY_AAD).ok_or(VaultError::WrongPassword)?);
        let mut key = Zeroizing::new([0u8; 32]);
        key.copy_from_slice(plain.get(..32).ok_or_else(|| VaultError::Corrupt("chave".into()))?);
        Ok(key)
    }
}

// ---------------------------------------------------------------------------------- cofre

/// A pasta privativa trancada: só dá para criar ou abrir com a senha.
pub struct Vault {
    dir: PathBuf,
}

impl Vault {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// `%APPDATA%\Ventude\privado`.
    pub fn default_dir() -> PathBuf {
        crate::paths::app_data_dir().join("privado")
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn exists(&self) -> bool {
        self.dir.join(HEADER).is_file()
    }

    pub fn create(&self, password: &str, cost: Cost) -> Res<Unlocked> {
        if self.exists() {
            return Err(VaultError::Exists);
        }
        fs::create_dir_all(self.dir.join(DATA))?;
        let master = Zeroizing::new(random::<32>());
        Header::wrap(password, &master, cost)?.write(&self.dir)?;
        let vault = Unlocked { dir: self.dir.clone(), key: master, items: Vec::new() };
        vault.save()?;
        Ok(vault)
    }

    pub fn unlock(&self, password: &str) -> Res<Unlocked> {
        let key = Header::read(&self.dir)?.unwrap_key(password)?;
        let mut vault = Unlocked { dir: self.dir.clone(), key, items: Vec::new() };
        vault.reload()?;
        Ok(vault)
    }
}

/// A pasta privativa aberta. A chave some da memória (zerada) quando isto é descartado.
pub struct Unlocked {
    dir: PathBuf,
    key: Zeroizing<[u8; 32]>,
    pub items: Vec<Item>,
}

impl Unlocked {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// O que as threads de trabalho precisam para cifrar e decifrar arquivos.
    pub fn sealer(&self) -> Sealer {
        Sealer { dir: self.dir.clone(), key: self.key.clone() }
    }

    /// Relê o índice do disco (outra janela pode ter mudado).
    pub fn reload(&mut self) -> Res<()> {
        let raw = match fs::read(self.dir.join(INDEX)) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.items.clear();
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        if raw.len() < 4 + 12 + TAG || &raw[..4] != INDEX_MAGIC {
            return Err(VaultError::Corrupt("índice".into()));
        }
        let nonce: [u8; 12] = raw[4..16].try_into().expect("12 bytes");
        let plain = Zeroizing::new(unseal(&self.key, nonce, &raw[16..], INDEX_AAD).ok_or_else(|| VaultError::Corrupt("índice".into()))?);
        let v: Value = serde_json::from_slice(&plain).map_err(|_| VaultError::Corrupt("índice".into()))?;
        self.items = v.get("itens").and_then(Value::as_array).map(|a| a.iter().filter_map(Item::from_json).collect()).unwrap_or_default();
        Ok(())
    }

    pub fn save(&self) -> Res<()> {
        let v = json!({"versao": 1, "itens": self.items.iter().map(Item::to_json).collect::<Vec<_>>()});
        let plain = Zeroizing::new(serde_json::to_vec(&v).unwrap_or_default());
        let nonce = random::<12>();
        let mut out = INDEX_MAGIC.to_vec();
        out.extend_from_slice(&nonce);
        out.extend(seal(&self.key, nonce, &plain, INDEX_AAD)?);
        write_atomic(&self.dir.join(INDEX), &out)?;
        Ok(())
    }

    /// O que há diretamente em `folder`.
    pub fn children(&self, folder: &str) -> Vec<&Item> {
        self.items.iter().filter(|i| same(&i.folder, folder)).collect()
    }

    pub fn get(&self, rel: &str) -> Option<&Item> {
        self.items.iter().find(|i| same(&i.rel(), rel))
    }

    pub fn is_folder(&self, rel: &str) -> bool {
        rel.is_empty() || self.get(rel).is_some_and(|i| i.is_dir)
    }

    /// "Nome.txt" livre em `folder`: "Nome.txt", "Nome (2).txt"...
    pub fn unique_name(&self, folder: &str, name: &str) -> String {
        let taken = |n: &str| self.items.iter().any(|i| same(&i.folder, folder) && same(&i.name, n));
        if !taken(name) {
            return name.to_string();
        }
        let (stem, ext) = match name.rfind('.') {
            Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
            _ => (name, ""),
        };
        (2..).map(|n| format!("{stem} ({n}){ext}")).find(|n| !taken(n)).expect("algum nome livre")
    }

    /// Cria uma pasta (com nome livre) e devolve o nome usado.
    pub fn new_folder(&mut self, parent: &str, base: &str) -> Res<String> {
        if !self.is_folder(parent) {
            return Err(VaultError::Invalid("Essa pasta não existe mais.".into()));
        }
        let name = self.unique_name(parent, base);
        let t = now();
        self.items.push(Item { name: name.clone(), folder: parent.into(), is_dir: true, modified: t, added: t, ..Default::default() });
        Ok(name)
    }

    pub fn rename(&mut self, rel: &str, new_name: &str) -> Res<()> {
        let new_name = new_name.trim();
        if !valid_name(new_name) {
            return Err(VaultError::Invalid("Um nome não pode ter \\ / : * ? \" < > |".into()));
        }
        let index = self.items.iter().position(|i| same(&i.rel(), rel)).ok_or_else(|| VaultError::Invalid("O item não existe mais.".into()))?;
        let folder = self.items[index].folder.clone();
        let clash = self.items.iter().enumerate().any(|(n, i)| n != index && same(&i.folder, &folder) && same(&i.name, new_name));
        if clash {
            return Err(VaultError::Invalid(format!("Já existe “{new_name}” aqui.")));
        }
        let old_rel = self.items[index].rel();
        self.items[index].name = new_name.to_string();
        if self.items[index].is_dir {
            let new_rel = self.items[index].rel();
            for item in &mut self.items {
                if inside(&item.folder, &old_rel) {
                    item.folder = format!("{new_rel}{}", &item.folder[old_rel.len()..]);
                }
            }
        }
        Ok(())
    }

    /// Tira do índice `rel` (e tudo dentro, se for pasta). Devolve os ids dos arquivos, para apagar
    /// com [`Sealer::discard`] depois de salvar o índice.
    pub fn remove(&mut self, rel: &str) -> Vec<String> {
        let mut ids = Vec::new();
        self.items.retain(|i| {
            let gone = same(&i.rel(), rel) || inside(&i.folder, rel);
            if gone && !i.id.is_empty() {
                ids.push(i.id.clone());
            }
            !gone
        });
        ids
    }

    /// `rel` e tudo dentro dele, com o caminho relativo a partir do próprio `rel` ("Fotos",
    /// "Fotos\a.jpg"...). Para restaurar ou salvar uma cópia.
    pub fn tree(&self, rel: &str) -> Vec<(Item, String)> {
        let Some(top) = self.get(rel).cloned() else { return Vec::new() };
        let base = top.folder.clone();
        let strip = |r: String| if base.is_empty() { r } else { r[base.len() + 1..].to_string() };
        let mut out = vec![(top.clone(), top.name.clone())];
        if top.is_dir {
            let mut inner: Vec<_> = self.items.iter().filter(|i| inside(&i.folder, rel)).cloned().collect();
            inner.sort_by_key(|i| i.folder.len()); // pastas antes do que há nelas
            out.extend(inner.into_iter().map(|i| {
                let r = i.rel();
                (i, strip(r))
            }));
        }
        out
    }

    /// Junta o que foi cifrado por [`Sealer::import`] em `folder`. Devolve o nome usado no topo.
    pub fn merge(&mut self, folder: &str, imported: &Imported) -> String {
        let top = self.unique_name(folder, &imported.name);
        let t = now();
        let base = join(folder, &top);
        for entry in &imported.entries {
            let (parent, name) = if entry.rel.is_empty() {
                (folder.to_string(), top.clone())
            } else {
                match entry.rel.rfind('\\') {
                    Some(cut) => (join(&base, &entry.rel[..cut]), entry.rel[cut + 1..].to_string()),
                    None => (base.clone(), entry.rel.clone()),
                }
            };
            self.items.push(Item {
                id: entry.id.clone(),
                name,
                folder: parent,
                is_dir: entry.is_dir,
                size: entry.size,
                modified: entry.modified,
                added: t,
                origin: imported.origin.clone(),
            });
        }
        top
    }

    /// Troca a senha (confere a atual). Os arquivos continuam como estão.
    pub fn change_password(&self, current: &str, new: &str, cost: Cost) -> Res<()> {
        self.sealer().change_password(current, new, cost)
    }
}

/// Um arquivo/pasta cifrado por [`Sealer::import`], ainda fora do índice.
#[derive(Clone, Debug, Default)]
pub struct Imported {
    /// Nome do que foi trazido (arquivo ou pasta).
    pub name: String,
    pub origin: String,
    /// `rel` vazio = o próprio item; senão o caminho dentro da pasta trazida.
    pub entries: Vec<ImportedEntry>,
    /// Arquivos que não deu para ler (sem permissão, em uso...).
    pub failed: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ImportedEntry {
    pub rel: String,
    pub id: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: f64,
}

impl Imported {
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter(|e| !e.id.is_empty()).map(|e| e.id.as_str())
    }

    pub fn bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }
}

/// Cifra e decifra arquivos (pode ir para outra thread). Leva uma cópia da chave, zerada ao sair.
#[derive(Clone)]
pub struct Sealer {
    dir: PathBuf,
    key: Zeroizing<[u8; 32]>,
}

fn modified_of(md: &fs::Metadata) -> f64 {
    md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Sealer {
    fn blob(&self, id: &str) -> Res<PathBuf> {
        if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(VaultError::Corrupt("id".into()));
        }
        Ok(self.dir.join(DATA).join(id))
    }

    /// Cifra um arquivo para `dados/`. Devolve (id, tamanho original).
    pub fn seal_file(&self, src: &Path) -> Res<(String, u64)> {
        let id = to_hex(&random::<16>());
        let target = self.blob(&id)?;
        fs::create_dir_all(self.dir.join(DATA))?;
        let tmp = target.with_extension("tmp");
        let result = self.seal_into(src, &id, &tmp);
        match result {
            Ok(size) => {
                fs::rename(&tmp, &target)?;
                Ok((id, size))
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    fn seal_into(&self, src: &Path, id: &str, tmp: &Path) -> Res<u64> {
        let mut input = File::open(src)?;
        let mut out = BufWriter::with_capacity(CHUNK + TAG, File::create(tmp)?);
        let prefix = random::<8>();
        out.write_all(BLOB_MAGIC)?;
        out.write_all(&prefix)?;
        let (mut cur, mut next) = (Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK));
        read_full(&mut input, &mut cur, CHUNK)?;
        let mut counter = 0u32;
        let mut total = 0u64;
        loop {
            if cur.len() == CHUNK {
                read_full(&mut input, &mut next, CHUNK)?;
            } else {
                next.clear();
            }
            let last = next.is_empty();
            out.write_all(&seal(&self.key, nonce_for(&prefix, counter), &cur, &chunk_aad(id, last))?)?;
            total += cur.len() as u64;
            if last {
                break;
            }
            std::mem::swap(&mut cur, &mut next);
            counter = counter.checked_add(1).ok_or_else(|| VaultError::Invalid("Arquivo grande demais.".into()))?;
        }
        out.flush()?;
        out.into_inner().map_err(|e| VaultError::Io(e.into_error()))?.sync_all()?;
        Ok(total)
    }

    /// Decifra `id` para `dest` (que não pode existir). Em caso de erro, nada fica no disco.
    pub fn open_to(&self, id: &str, dest: &Path) -> Res<()> {
        let result = self.open_into(id, dest);
        if result.is_err() {
            let _ = fs::remove_file(dest);
        }
        result
    }

    fn open_into(&self, id: &str, dest: &Path) -> Res<()> {
        let mut input = File::open(self.blob(id)?)?;
        let mut head = [0u8; 12];
        input.read_exact(&mut head).map_err(|_| VaultError::Corrupt("arquivo".into()))?;
        if &head[..4] != BLOB_MAGIC {
            return Err(VaultError::Corrupt("arquivo".into()));
        }
        let prefix: [u8; 8] = head[4..].try_into().expect("8 bytes");
        let mut out = BufWriter::with_capacity(CHUNK, fs::OpenOptions::new().write(true).create_new(true).open(dest)?);
        let (mut cur, mut next) = (Vec::new(), Vec::new());
        read_full(&mut input, &mut cur, CHUNK + TAG)?;
        let mut counter = 0u32;
        loop {
            if cur.len() == CHUNK + TAG {
                read_full(&mut input, &mut next, CHUNK + TAG)?;
            } else {
                next.clear();
            }
            let last = next.is_empty();
            let plain = unseal(&self.key, nonce_for(&prefix, counter), &cur, &chunk_aad(id, last))
                .ok_or_else(|| VaultError::Corrupt("arquivo alterado ou incompleto".into()))?;
            out.write_all(&plain)?;
            if last {
                break;
            }
            std::mem::swap(&mut cur, &mut next);
            counter = counter.checked_add(1).ok_or_else(|| VaultError::Corrupt("arquivo".into()))?;
        }
        out.flush()?;
        Ok(())
    }

    /// Começo do arquivo decifrado (até `max` bytes, só do primeiro bloco): visualização de texto.
    pub fn read_head(&self, id: &str, max: usize) -> Res<Vec<u8>> {
        let mut input = File::open(self.blob(id)?)?;
        let len = input.metadata()?.len() as usize;
        let mut head = [0u8; 12];
        input.read_exact(&mut head).map_err(|_| VaultError::Corrupt("arquivo".into()))?;
        if &head[..4] != BLOB_MAGIC {
            return Err(VaultError::Corrupt("arquivo".into()));
        }
        let prefix: [u8; 8] = head[4..].try_into().expect("8 bytes");
        let mut chunk = Vec::new();
        read_full(&mut input, &mut chunk, CHUNK + TAG)?;
        let last = len - 12 <= CHUNK + TAG;
        let mut plain = unseal(&self.key, nonce_for(&prefix, 0), &chunk, &chunk_aad(id, last)).ok_or_else(|| VaultError::Corrupt("arquivo".into()))?;
        plain.truncate(max);
        Ok(plain)
    }

    /// Apaga arquivos cifrados que saíram do índice.
    pub fn discard(&self, ids: &[String]) {
        for id in ids {
            if let Ok(path) = self.blob(id) {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Cifra um arquivo ou uma pasta inteira (o que der; os que falharem ficam em `failed`).
    /// `progress(bytes)` é chamado depois de cada arquivo.
    pub fn import(&self, src: &Path, progress: &mut dyn FnMut(u64)) -> Res<Imported> {
        let md = fs::metadata(src)?;
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !valid_name(&name) {
            return Err(VaultError::Invalid(format!("Não dá para guardar “{}”.", src.display())));
        }
        if src.starts_with(&self.dir) {
            return Err(VaultError::Invalid("Esse item já está na pasta privativa.".into()));
        }
        let origin = src.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut imported = Imported { name, origin, ..Default::default() };
        if !md.is_dir() {
            let (id, size) = self.seal_file(src)?;
            progress(size);
            imported.entries.push(ImportedEntry { rel: String::new(), id, is_dir: false, size, modified: modified_of(&md) });
            return Ok(imported);
        }
        imported.entries.push(ImportedEntry { is_dir: true, modified: modified_of(&md), ..Default::default() });
        // Em largura: as pastas aparecem antes do que há dentro delas.
        let mut queue = std::collections::VecDeque::from([(src.to_path_buf(), String::new())]);
        while let Some((dir, rel)) = queue.pop_front() {
            let read = match fs::read_dir(&dir) {
                Ok(read) => read,
                Err(_) => {
                    imported.failed.push(dir.to_string_lossy().into_owned());
                    continue;
                }
            };
            for entry in read.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                let child = join(&rel, &name);
                let Ok(md) = fs::symlink_metadata(&path) else {
                    imported.failed.push(path.to_string_lossy().into_owned());
                    continue;
                };
                if md.file_type().is_symlink() {
                    imported.failed.push(path.to_string_lossy().into_owned()); // atalhos de pasta: não segue
                } else if md.is_dir() {
                    imported.entries.push(ImportedEntry { rel: child.clone(), is_dir: true, modified: modified_of(&md), ..Default::default() });
                    queue.push_back((path, child));
                } else {
                    match self.seal_file(&path) {
                        Ok((id, size)) => {
                            progress(size);
                            imported.entries.push(ImportedEntry { rel: child, id, is_dir: false, size, modified: modified_of(&md) });
                        }
                        Err(_) => imported.failed.push(path.to_string_lossy().into_owned()),
                    }
                }
            }
        }
        Ok(imported)
    }

    /// Decifra uma árvore de [`Unlocked::tree`] dentro de `dest` (o topo recebe `top_name`).
    pub fn export(&self, tree: &[(Item, String)], dest: &Path, top_name: &str) -> Res<PathBuf> {
        let Some((_, top_rel)) = tree.first() else { return Err(VaultError::Invalid("Nada para restaurar.".into())) };
        let root = dest.join(top_name);
        for (item, rel) in tree {
            let target = if rel == top_rel { root.clone() } else { root.join(&rel[top_rel.len() + 1..]) };
            if item.is_dir {
                fs::create_dir_all(&target)?;
            } else {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                self.open_to(&item.id, &target)?;
            }
        }
        Ok(root)
    }

    pub fn change_password(&self, current: &str, new: &str, cost: Cost) -> Res<()> {
        let header = Header::read(&self.dir)?;
        let key = header.unwrap_key(current)?;
        if key[..] != self.key[..] {
            return Err(VaultError::WrongPassword);
        }
        Header::wrap(new, &self.key, cost)?.write(&self.dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHEAP: Cost = Cost { memory_kib: 64, passes: 1, lanes: 1 };

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + i / 7) as u8).collect()
    }

    #[test]
    fn create_unlock_and_password() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path().join("privado"));
        assert!(!vault.exists());
        assert!(matches!(vault.unlock("x"), Err(VaultError::Missing)));
        let open = vault.create("segredo", CHEAP).unwrap();
        assert!(vault.exists());
        assert!(matches!(vault.create("outra", CHEAP), Err(VaultError::Exists)));
        assert!(matches!(vault.unlock("errada"), Err(VaultError::WrongPassword)));
        drop(open);
        let mut open = vault.unlock("segredo").unwrap();
        let name = open.new_folder("", "Fotos").unwrap();
        open.save().unwrap();
        assert!(matches!(open.change_password("errada", "nova", CHEAP), Err(VaultError::WrongPassword)));
        open.change_password("segredo", "nova senha", CHEAP).unwrap();
        assert!(matches!(vault.unlock("segredo"), Err(VaultError::WrongPassword)));
        let again = vault.unlock("nova senha").unwrap();
        assert_eq!(again.children("")[0].name, name);
        // Nada legível no disco.
        let header = fs::read_to_string(vault.dir().join(HEADER)).unwrap();
        assert!(!header.contains("segredo") && !header.contains("nova"));
        assert!(!String::from_utf8_lossy(&fs::read(vault.dir().join(INDEX)).unwrap()).contains("Fotos"));
    }

    #[test]
    fn files_round_trip_in_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let open = Vault::new(dir.path().join("privado")).create("s", CHEAP).unwrap();
        let sealer = open.sealer();
        for len in [0, 5, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK + 3] {
            let src = dir.path().join(format!("a{len}.bin"));
            fs::write(&src, data(len)).unwrap();
            let (id, size) = sealer.seal_file(&src).unwrap();
            assert_eq!(size, len as u64);
            let blob = fs::read(sealer.blob(&id).unwrap()).unwrap();
            assert_eq!(blob.len(), 12 + len + TAG * len.div_ceil(CHUNK).max(1));
            let out = dir.path().join(format!("b{len}.bin"));
            sealer.open_to(&id, &out).unwrap();
            assert_eq!(fs::read(&out).unwrap(), data(len), "tamanho {len}");
            assert_eq!(sealer.read_head(&id, 10).unwrap(), data(len.min(10)));
            assert!(sealer.open_to(&id, &out).is_err(), "não sobrescreve");
        }
    }

    #[test]
    fn tampering_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let open = Vault::new(dir.path().join("privado")).create("s", CHEAP).unwrap();
        let sealer = open.sealer();
        let src = dir.path().join("a.bin");
        fs::write(&src, data(CHUNK + 100)).unwrap();
        let (id, _) = sealer.seal_file(&src).unwrap();
        let blob_path = sealer.blob(&id).unwrap();
        let blob = fs::read(&blob_path).unwrap();
        // Um byte trocado.
        let mut flipped = blob.clone();
        flipped[40] ^= 1;
        fs::write(&blob_path, &flipped).unwrap();
        assert!(sealer.open_to(&id, &dir.path().join("x1")).is_err());
        assert!(!dir.path().join("x1").exists(), "não deixa pedaço decifrado");
        // O último bloco arrancado: o anterior não estava marcado como último.
        fs::write(&blob_path, &blob[..12 + CHUNK + TAG]).unwrap();
        assert!(sealer.open_to(&id, &dir.path().join("x2")).is_err());
        // Outro arquivo no lugar deste (os ids entram na conta).
        fs::write(&src, data(10)).unwrap();
        let (other, _) = sealer.seal_file(&src).unwrap();
        fs::copy(sealer.blob(&other).unwrap(), &blob_path).unwrap();
        assert!(sealer.open_to(&id, &dir.path().join("x3")).is_err());
        // Ids estranhos não viram caminho.
        assert!(sealer.open_to("..\\..\\x", &dir.path().join("x4")).is_err());
    }

    #[test]
    fn folders_import_rename_and_export() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path().join("privado"));
        let mut open = vault.create("s", CHEAP).unwrap();
        let sealer = open.sealer();
        let src = dir.path().join("Viagem");
        fs::create_dir_all(src.join("Dia 1")).unwrap();
        fs::write(src.join("lista.txt"), b"mala").unwrap();
        fs::write(src.join("Dia 1").join("foto.jpg"), data(3000)).unwrap();
        let mut seen = 0;
        let imported = sealer.import(&src, &mut |n| seen += n).unwrap();
        assert_eq!((seen, imported.bytes(), imported.failed.len()), (3004, 3004, 0));
        assert_eq!(open.merge("", &imported), "Viagem");
        // De novo: vira "Viagem (2)".
        let twice = sealer.import(&src, &mut |_| {}).unwrap();
        assert_eq!(open.merge("", &twice), "Viagem (2)");
        let file = sealer.import(&src.join("lista.txt"), &mut |_| {}).unwrap();
        assert_eq!(open.merge("Viagem", &file), "lista (2).txt");
        open.save().unwrap();

        let mut open = vault.unlock("s").unwrap();
        let mut names: Vec<_> = open.children("Viagem").iter().map(|i| i.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["Dia 1", "lista (2).txt", "lista.txt"]);
        assert_eq!(open.get("viagem\\dia 1\\FOTO.jpg").unwrap().size, 3000);
        assert!(open.rename("Viagem\\lista.txt", "a/b").is_err());
        assert!(open.rename("Viagem\\lista.txt", "Dia 1").is_err());
        open.rename("Viagem", "Férias").unwrap();
        assert!(open.get("Férias\\Dia 1\\foto.jpg").is_some() && open.get("Viagem\\Dia 1").is_none());

        let out = dir.path().join("restaurado");
        fs::create_dir_all(&out).unwrap();
        let tree = open.tree("Férias");
        assert_eq!(tree.len(), 5);
        let root = sealer.export(&tree, &out, "Férias").unwrap();
        assert_eq!(fs::read(root.join("Dia 1").join("foto.jpg")).unwrap(), data(3000));
        assert_eq!(fs::read(root.join("lista (2).txt")).unwrap(), b"mala");
        let single = open.tree("Férias\\lista.txt");
        assert_eq!(single.len(), 1);
        sealer.export(&single, &out, "solta.txt").unwrap();
        assert_eq!(fs::read(out.join("solta.txt")).unwrap(), b"mala");

        let ids = open.remove("Férias");
        assert_eq!(ids.len(), 3);
        sealer.discard(&ids);
        assert_eq!(open.items.len(), 4); // "Viagem (2)" e o que há nela
        assert_eq!(fs::read_dir(vault.dir().join(DATA)).unwrap().count(), 2);
        assert_eq!(imported.origin, dir.path().to_string_lossy());
    }

    #[test]
    fn names() {
        assert!(valid_name("Relatório (2).pdf"));
        for bad in ["", " ", ".", "..", "a\\b", "a/b", "c:", "x?", "a\u{1}"] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert_eq!(join("", "a"), "a");
        assert_eq!(join("a\\b", "c"), "a\\b\\c");
        assert!(inside("a\\b", "A") && !inside("ab", "a"));
        assert_eq!(from_hex(&to_hex(&[0, 255, 16])), Some(vec![0, 255, 16]));
        assert_eq!(from_hex("abc"), None);
    }
}
