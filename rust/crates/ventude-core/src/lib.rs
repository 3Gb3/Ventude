//! Núcleo do Ventude sem interface: pastas de dados, o banco único (`ventude.db`, mesmo esquema da
//! versão em Python, então as duas leem os mesmos ajustes, atalhos, agenda e segredos), segredos
//! protegidos pelo DPAPI, formatação em português, calculadora, a busca e a pasta privativa (arquivos cifrados com senha).

pub mod apps;
pub mod calc;
pub mod config;
pub mod fmt;
pub mod logs;
pub mod notices;
pub mod shelf;
pub mod paths;
pub mod search;
pub mod secrets;
pub mod sites;
pub mod store;
pub mod timer;
pub mod vault;

pub use config::Settings;
pub use store::Store;
