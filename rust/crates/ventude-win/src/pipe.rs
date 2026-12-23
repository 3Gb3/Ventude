//! Canal local de mensagens curtas (named pipe) entre processos do Ventude do mesmo usuário.

use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GENERIC_WRITE, GetLastError, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows::core::HSTRING;

/// Escuta `name` numa thread; cada mensagem completa vai para `on_message`. Passando de
/// `max_bytes`, a leitura para (quem recebe recusa pelo tamanho).
pub fn serve(name: String, max_bytes: usize, on_message: impl Fn(Vec<u8>) + Send + 'static) {
    let spawned = std::thread::Builder::new().name("ventude-ipc".into()).spawn(move || {
        let wide = HSTRING::from(name.as_str());
        loop {
            let pipe = unsafe {
                CreateNamedPipeW(
                    &wide,
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    0,
                    4096,
                    0,
                    None,
                )
            };
            if pipe.is_invalid() {
                log::warn!("canal local: não deu para criar {name}");
                return;
            }
            let connected = unsafe { ConnectNamedPipe(pipe, None) }.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            if connected {
                on_message(read_all(pipe, max_bytes));
            }
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("canal local: {e}");
    }
}

fn read_all(pipe: HANDLE, max_bytes: usize) -> Vec<u8> {
    let mut payload = Vec::new();
    let mut buf = [0u8; 1024];
    while payload.len() <= max_bytes + 64 {
        let mut read = 0u32;
        if unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) }.is_err() || read == 0 {
            break; // o cliente fechou (ERROR_BROKEN_PIPE)
        }
        payload.extend_from_slice(&buf[..read as usize]);
    }
    payload
}

/// Manda `payload` para quem escuta `name`. `false` se ninguém escuta.
pub fn send(name: &str, payload: &[u8]) -> bool {
    unsafe {
        let Ok(pipe) = CreateFileW(&HSTRING::from(name), GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) else {
            return false;
        };
        let mut written = 0u32;
        let ok = WriteFile(pipe, Some(payload), Some(&mut written), None).is_ok();
        let _ = CloseHandle(pipe);
        ok
    }
}
