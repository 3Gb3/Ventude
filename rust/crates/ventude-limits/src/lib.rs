//! Limites de uso das IAs. Cada provedor lê o login que a ferramenta dele já deixou na máquina
//! (ou o que o usuário colou do navegador) e devolve um [`Report`]: as janelas de uso (sessão,
//! semana...) com quanto foi usado e quando renova.
//!
//! Provedores: Claude, Antigravity (Gemini), Grok, Codex, Cursor e Copilot.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod grok;
pub mod model;
pub mod net;
pub mod time;
pub mod web;

pub use model::{FetchContext, Fetched, ProviderError, Report, Window};
pub use net::{Http, Net, NetError, Request};

/// Consulta um provedor. `None`: provedor desconhecido.
pub fn fetch(provider: &str, ctx: &FetchContext) -> Option<Fetched> {
    Some(match provider {
        "claude" => claude::fetch(ctx),
        "antigravity" => antigravity::fetch(ctx),
        "grok" => grok::fetch(ctx),
        "codex" => codex::fetch(ctx),
        "cursor" => cursor::fetch(ctx),
        "copilot" => copilot::fetch(ctx),
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use crate::model::FetchContext;
    use crate::net::{Http, NetError, Request};

    /// HTTP falso: cada requisição passa pela função do teste.
    pub struct Fake<F: Fn(&Request) -> Result<Value, NetError> + Send + Sync>(F);

    impl<F: Fn(&Request) -> Result<Value, NetError> + Send + Sync> Fake<F> {
        pub fn new(f: F) -> Self {
            Self(f)
        }
    }

    impl<F: Fn(&Request) -> Result<Value, NetError> + Send + Sync> Http for Fake<F> {
        fn send(&self, req: &Request) -> Result<Vec<u8>, NetError> {
            (self.0)(req).map(|v| serde_json::to_vec(&v).unwrap())
        }
    }

    /// HTTP falso que devolve bytes crus (respostas binárias, como o gRPC-web do Grok).
    pub struct Raw<F: Fn(&Request) -> Result<Vec<u8>, NetError> + Send + Sync>(F);

    impl<F: Fn(&Request) -> Result<Vec<u8>, NetError> + Send + Sync> Raw<F> {
        pub fn new(f: F) -> Self {
            Self(f)
        }
    }

    impl<F: Fn(&Request) -> Result<Vec<u8>, NetError> + Send + Sync> Http for Raw<F> {
        fn send(&self, req: &Request) -> Result<Vec<u8>, NetError> {
            (self.0)(req)
        }
    }

    /// JWT de teste (só o corpo importa).
    pub fn jwt(claims: &Value) -> String {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let raw = serde_json::to_vec(claims).unwrap();
        let mut out = String::new();
        for chunk in raw.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..=chunk.len() {
                out.push(ABC[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        format!("e30.{out}.sig")
    }

    /// Pasta de usuário vazia e só deste teste.
    pub fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ventude-limits-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn ctx<'a>(home: &Path, mode: &str, secrets: &[(&str, &str)], http: &'a dyn Http) -> FetchContext<'a> {
        let secrets: HashMap<String, String> = secrets.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let secret: &'a dyn Fn(&str) -> String = Box::leak(Box::new(move |name: &str| secrets.get(name).cloned().unwrap_or_default()));
        FetchContext { mode: mode.into(), home: home.to_path_buf(), secret, previous: None, options: HashMap::new(), http }
    }
}
