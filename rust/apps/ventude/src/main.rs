//! Ventude: a ilha (pílula e painel), o Lançador, a Doca, a bandeja, o atalho global e o canal
//! local. Os dados ficam em `%APPDATA%\Ventude` (`ventude.db`), os mesmos da antiga versão em Python.

#![windows_subsystem = "windows"]

mod command;
mod dock_model;
mod finder;
mod host;
mod ipc;
mod island;
mod limits;

slint::include_modules!();

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `ventude notify --title ... --text ...`: aviso na ilha que já está aberta.
    if args.first().is_some_and(|a| a == "notify") {
        if let Some(payload) = ipc::notify_payload(&args[1..]) {
            ipc::send(&payload);
        }
        return;
    }
    // Uma ilha só: a segunda execução só traz a primeira para a frente.
    let _instance = unsafe { CreateMutexW(None, true, w!("Local\\VentudeRust")) };
    // (o modo de teste roda fora da tela, junto com o Ventude instalado)
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS && island::test_dir().is_none() {
        ipc::send(b"show");
        return;
    }
    ventude_core::logs::init();
    log::info!("Ventude {} iniciado", env!("VENTUDE_VERSION"));
    // Se algo quebrar com a barra do Windows escondida, ela volta antes de o programa cair.
    if island::test_dir().is_none() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            island::recover_taskbar();
            previous(info);
        }));
    }
    if let Err(e) = ventude_surface::init() {
        log::error!("{e}");
        return;
    }
    if let Err(e) = island::run() {
        log::error!("{e}");
    }
}
