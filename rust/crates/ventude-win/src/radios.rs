//! Rádios: nome da rede Wi-Fi conectada (WLAN API) e o Bluetooth (Windows.Devices.Radios), para os
//! Controles da ilha. Tudo aqui bloqueia: chame fora da interface.

use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::NetworkManagement::WiFi::{
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
    wlan_interface_state_connected, wlan_intf_opcode_current_connection,
};

use crate::com::ComApartment;

/// Nome (SSID) da rede Wi-Fi conectada. `None` sem Wi-Fi ou quando o Windows esconde o nome
/// (no Windows 11 24H2 isso pede a permissão de Localização para apps da área de trabalho).
pub fn wifi_ssid() -> Option<String> {
    unsafe {
        let mut version = 0u32;
        let mut client = HANDLE::default();
        if WlanOpenHandle(2, None, &mut version, &mut client) != ERROR_SUCCESS.0 {
            return None;
        }
        let mut found = None;
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(client, None, &mut list) == ERROR_SUCCESS.0 && !list.is_null() {
            let count = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), count);
            for info in items {
                if info.isState != wlan_interface_state_connected {
                    continue;
                }
                let mut size = 0u32;
                let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
                if WlanQueryInterface(client, &info.InterfaceGuid, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None) == ERROR_SUCCESS.0
                    && !data.is_null()
                {
                    let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                    let ssid = &attrs.wlanAssociationAttributes.dot11Ssid;
                    let len = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
                    let name = String::from_utf8_lossy(&ssid.ucSSID[..len]).trim().to_string();
                    WlanFreeMemory(data);
                    if !name.is_empty() {
                        found = Some(name);
                        break;
                    }
                }
            }
            WlanFreeMemory(list as *const _);
        }
        WlanCloseHandle(client, None);
        found
    }
}

fn bluetooth_radio() -> Option<Radio> {
    let _com = ComApartment::mta();
    if Radio::RequestAccessAsync().and_then(|op| op.join()).ok()? != RadioAccessStatus::Allowed {
        return None;
    }
    let radios = Radio::GetRadiosAsync().and_then(|op| op.join()).ok()?;
    (0..radios.Size().ok()?).filter_map(|i| radios.GetAt(i).ok()).find(|r| r.Kind().ok() == Some(RadioKind::Bluetooth))
}

/// Bluetooth ligado? `None` sem adaptador (ou sem permissão).
pub fn bluetooth() -> Option<bool> {
    let radio = bluetooth_radio()?;
    Some(radio.State().ok()? == RadioState::On)
}

/// Liga ou desliga o Bluetooth.
pub fn set_bluetooth(on: bool) -> Result<(), String> {
    let radio = bluetooth_radio().ok_or("Este PC não tem Bluetooth (ou o Windows não deixou mexer nele)")?;
    let state = if on { RadioState::On } else { RadioState::Off };
    let result = radio.SetStateAsync(state).and_then(|op| op.join()).map_err(|e| e.message())?;
    if result == RadioAccessStatus::Allowed { Ok(()) } else { Err("O Windows não deixou mudar o Bluetooth".into()) }
}

#[cfg(test)]
mod tests {
    /// Só leitura: diz se achou o Wi-Fi e o Bluetooth (sem mostrar o nome da rede).
    #[test]
    #[ignore = "lê os rádios desta máquina"]
    fn reads_radios() {
        println!("wifi: {}", if super::wifi_ssid().is_some() { "com nome" } else { "sem nome" });
        println!("bluetooth: {:?}", super::bluetooth());
    }
}
