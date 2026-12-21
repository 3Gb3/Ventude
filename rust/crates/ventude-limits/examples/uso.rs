//! Mostra os limites de um provedor com o login desta máquina, sem renovar token nenhum.
//! `cargo run -p ventude-limits --example uso -- claude`

use std::collections::HashMap;

use ventude_limits::model::now;
use ventude_limits::{FetchContext, Net};

fn main() {
    let provider = std::env::args().nth(1).unwrap_or_else(|| "claude".into());
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(Into::into).unwrap_or_default();
    let no_secret = |_: &str| String::new();
    let mut options = HashMap::new();
    options.insert("claude_refresh".to_string(), serde_json::json!(false));
    let ctx = FetchContext { mode: "auto".into(), home, secret: &no_secret, previous: None, options, http: &Net };
    let started = std::time::Instant::now();
    match ventude_limits::fetch(&provider, &ctx) {
        None => println!("{provider}: ainda não migrado"),
        Some(Err(e)) => println!("{provider}: erro: {e}"),
        Some(Ok(report)) => {
            println!("{} [{}] plano={:?} fonte={:?} {}", report.name(), report.state, report.plan, report.source, report.message);
            for w in &report.windows {
                let resets = w.resets_at.map(|r| format!("renova em {:.1} h", (r - now()) / 3600.0)).unwrap_or_default();
                println!("  {:<28} {:>5.1}%  {resets}", w.label, w.used.unwrap_or(f64::NAN));
            }
        }
    }
    println!("({} ms)", started.elapsed().as_millis());
}
