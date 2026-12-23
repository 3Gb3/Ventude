//! Uma janela só: achar a janela já aberta do mesmo programa e a trava de "estou abrindo".

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::{BOOL, HSTRING};

/// Janelas visíveis de outros processos do mesmo .exe, da usada por último para a mais antiga.
pub fn sibling_windows() -> Vec<(isize, u32)> {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        unsafe {
            let out = &mut *(data.0 as *mut Vec<(isize, u32)>);
            let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if IsWindowVisible(hwnd).as_bool() && !owned && GetWindowTextLengthW(hwnd) > 0 {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                out.push((hwnd.0 as isize, pid));
            }
        }
        true.into()
    }
    let me = std::process::id();
    let own = crate::process::image_path(me).to_lowercase();
    let mut all: Vec<(isize, u32)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    all.retain(|(_, pid)| *pid != me && !own.is_empty() && crate::process::image_path(*pid).to_lowercase() == own);
    all
}

/// Trava entre processos enquanto um deles abre a janela (dois cliques seguidos não abrem duas).
/// Solta sozinha ao sair de cena; precisa ser solta na thread que a pegou.
pub struct Opening(HANDLE);

impl Opening {
    pub fn wait(name: &str, millis: u32) -> Option<Self> {
        unsafe {
            let handle = CreateMutexW(None, false, &HSTRING::from(name)).ok()?;
            WaitForSingleObject(handle, millis);
            Some(Self(handle))
        }
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}
