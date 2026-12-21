//! Serviços on-line do Ventude (mesmo cache e mesmas regras da versão em Python).
//!
//! Tudo aqui faz rede pelo [`ventude_limits::net::Http`], então os testes usam respostas fixas.

pub mod lyrics;
pub mod market;
pub mod news;
pub mod text;
pub mod updates;
pub mod weather;

pub use ventude_limits::net::{Http, Net};
