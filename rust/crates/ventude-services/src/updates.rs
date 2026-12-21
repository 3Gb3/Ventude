//! Atualização automática pelo GitHub: cada push na main gera uma Release (vX.Y.N) com o
//! instalador `Ventude-Setup.exe`. O app consulta a última, baixa (conferindo o SHA-256 publicado)
//! e roda o instalador em silêncio; ele fecha o Ventude, atualiza e reabre.

use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};
use ventude_limits::net::{Http, Request};

pub const REPO: &str = "3Gb3/Ventude";
pub const LATEST_URL: &str = "https://api.github.com/repos/3Gb3/Ventude/releases/latest";
pub const ASSET_NAME: &str = "Ventude-Setup.exe";
pub const SETUP_ARGS: &[&str] = &["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS"];
const TRUSTED_HOSTS: &[&str] = &["github.com", "githubusercontent.com"];

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub page: String,
}

/// "v3.0.12" -> [3, 0, 12] (até 4 números; sem número nenhum vira [0]).
pub fn parse_version(text: &str) -> Vec<u64> {
    let numbers: Vec<u64> = text.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).take(4).filter_map(|s| s.parse().ok()).collect();
    if numbers.is_empty() { vec![0] } else { numbers }
}

/// Só o app instalado se atualiza (rodando do código-fonte, use git pull).
pub fn enabled(installed: bool) -> bool {
    if std::env::var_os("VENTUDE_NO_UPDATE").is_some() {
        return false;
    }
    installed || std::env::var_os("VENTUDE_FORCE_UPDATE_CHECK").is_some()
}

/// A Release serve? (mais nova, publicada e com o instalador anexado)
pub fn parse_release(data: &Value, current: &str) -> Option<Update> {
    if data.get("draft").and_then(Value::as_bool).unwrap_or(false) || data.get("prerelease").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let tag = data.get("tag_name")?.as_str()?;
    if parse_version(tag) <= parse_version(current) {
        return None;
    }
    let asset = data.get("assets")?.as_array()?.iter().find(|a| a.get("name").and_then(Value::as_str) == Some(ASSET_NAME))?;
    let url = asset.get("browser_download_url")?.as_str()?.to_string();
    let digest = asset.get("digest").and_then(Value::as_str).unwrap_or_default();
    Some(Update {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        notes: data.get("body").and_then(Value::as_str).unwrap_or_default().trim().to_string(),
        url,
        size: asset.get("size").and_then(Value::as_u64).unwrap_or(0),
        sha256: digest.strip_prefix("sha256:").unwrap_or_default().to_lowercase(),
        page: data.get("html_url").and_then(Value::as_str).unwrap_or_default().to_string(),
    })
}

/// Consulta a última Release. Falha de rede vira `None` (nunca atrapalha o app).
pub fn check(http: &dyn Http, current: &str) -> Option<Update> {
    let req = Request::get(LATEST_URL).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28").timeout(10);
    match http.json(&req) {
        Ok(data) => parse_release(&data, current),
        Err(e) => {
            log::info!("Sem informação de atualização agora: {e}");
            None
        }
    }
}

fn trusted(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', ':', '?']).next().unwrap_or_default().to_lowercase();
    TRUSTED_HOSTS.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// Baixa o instalador para `folder` (apaga os antigos) e confere o SHA-256.
pub fn download(http: &dyn Http, update: &Update, folder: &Path) -> Result<PathBuf, String> {
    if !trusted(&update.url) {
        return Err("endereço de download inesperado".into());
    }
    if let Ok(entries) = std::fs::read_dir(folder) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("Ventude-Setup-") && name.ends_with(".exe") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let bytes = http.send(&Request::get(&update.url).timeout(300)).map_err(|e| e.to_string())?;
    if bytes.is_empty() {
        return Err("o download veio vazio".into());
    }
    if !update.sha256.is_empty() {
        let got: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if got != update.sha256 {
            return Err("o arquivo baixado não confere com o publicado no GitHub".into());
        }
    }
    let target = folder.join(format!("Ventude-Setup-{}.exe", update.version));
    std::fs::write(&target, &bytes).map_err(|e| e.to_string())?;
    Ok(target)
}

/// Roda o instalador em silêncio, solto do Ventude (ele fecha o app, atualiza e reabre).
pub fn launch_installer(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::process::Command::new(path).args(SETUP_ARGS).creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP).spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use ventude_limits::net::NetError;

    struct Fake(Vec<u8>);
    impl Http for Fake {
        fn send(&self, _req: &Request) -> Result<Vec<u8>, NetError> {
            Ok(self.0.clone())
        }
    }

    fn release(tag: &str, digest: &str) -> Value {
        json!({
            "tag_name": tag, "body": " Notas ", "html_url": "https://github.com/3Gb3/Ventude/releases/x",
            "assets": [{"name": "Ventude-Setup.exe", "browser_download_url": "https://github.com/3Gb3/Ventude/releases/download/x/Ventude-Setup.exe", "size": 3, "digest": digest}]
        })
    }

    #[test]
    fn versions_and_releases() {
        assert_eq!(parse_version("v3.0.12"), vec![3, 0, 12]);
        assert_eq!(parse_version("nada"), vec![0]);
        assert!(parse_version("3.1.0") > parse_version("3.0.99"));
        let up = parse_release(&release("v3.0.5", "sha256:ABC"), "3.0.4").unwrap();
        assert_eq!((up.version.as_str(), up.sha256.as_str(), up.notes.as_str()), ("3.0.5", "abc", "Notas"));
        assert!(parse_release(&release("v3.0.4", ""), "3.0.4").is_none(), "mesma versão");
        assert!(parse_release(&release("v1.1.9", ""), "3.0.0-alpha.1").is_none(), "nunca volta para o Python");
        let mut pre = release("v9.0.0", "");
        pre["prerelease"] = json!(true);
        assert!(parse_release(&pre, "3.0.0").is_none());
        assert!(trusted("https://objects.githubusercontent.com/a"));
        assert!(!trusted("https://github.com.evil.example/a"));
        assert!(!trusted("http://github.com/a"));
    }

    #[test]
    fn download_checks_the_digest() {
        let dir = std::env::temp_dir().join(format!("ventude-upd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sum: String = Sha256::digest(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        let good = parse_release(&release("v3.0.5", &format!("sha256:{sum}")), "3.0.4").unwrap();
        let path = download(&Fake(b"abc".to_vec()), &good, &dir).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        assert!(download(&Fake(b"xyz".to_vec()), &good, &dir).is_err(), "SHA-256 diferente");
        let mut evil = good.clone();
        evil.url = "https://example.com/Ventude-Setup.exe".into();
        assert!(download(&Fake(b"abc".to_vec()), &evil, &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
