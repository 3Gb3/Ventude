//! O que o Ventude pede ao Windows, sem passar por Python nem `ctypes`: ícones e miniaturas reais
//! (`IShellItemImageFactory`), pastas conhecidas e discos, o menu de contexto do Explorer
//! (`IContextMenu`), operações de arquivo com Lixeira e desfazer (`IFileOperation` e os verbos do
//! Shell), abrir/propriedades e a barra de título escura do Windows 11.

#![cfg(windows)]

pub mod audio;
pub mod capture;
pub mod clipboard;
pub mod com;
pub mod dragdrop;
pub mod dwm;
pub mod fileops;
pub mod folders;
pub mod hardware;
pub mod icons;
pub mod instance;
pub mod keys;
pub mod launch;
pub mod media;
pub mod nightlight;
pub mod ocr;
pub mod pipe;
pub mod power;
pub mod privacy;
pub mod process;
pub mod radios;
pub mod registry;
pub mod shell;
pub mod shortcut;
pub mod taskbar;
pub mod tray;
pub mod window;
pub mod winnotify;

pub use com::{ComApartment, wide};
