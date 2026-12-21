//! Luz noturna do Windows ligada/desligada direto (sem abrir as Configurações).
//!
//! Não há API pública: o estado fica num blob do CloudStore em HKCU e o Windows aplica a mudança
//! assim que o valor é regravado. Desligada: `... 2A 2B 0E 13 | 43 42 01 00 | D0 0A ...`; ligada:
//! `... 2A 2B 0E 15 | 43 42 01 00 | 10 00 | D0 0A ...`. Os bytes 10..14 são um carimbo de tempo:
//! sobe um para o Windows perceber. Formato desconhecido: nada é gravado.

use crate::registry;

const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate";
const SIZE_BYTE: usize = 18;
const OFF: u8 = 0x13;
const ON: u8 = 0x15;
const HEADER: [u8; 4] = [0x43, 0x42, 0x01, 0x00];
const HEADER_AT: usize = 19;
const FLAG: [u8; 2] = [0x10, 0x00];

/// Ligada pelo blob; `None` se o formato não for o conhecido.
pub fn is_on(data: &[u8]) -> Option<bool> {
    if data.len() <= HEADER_AT + 4 || data[HEADER_AT..HEADER_AT + 4] != HEADER {
        return None;
    }
    if data[SIZE_BYTE] == ON && data.get(HEADER_AT + 4..HEADER_AT + 6) == Some(&FLAG[..]) {
        return Some(true);
    }
    (data[SIZE_BYTE] == OFF).then_some(false)
}

/// Blob novo com a luz noturna ligada/desligada.
pub fn toggled(data: &[u8], on: bool) -> Option<Vec<u8>> {
    let state = is_on(data)?;
    let mut out = data.to_vec();
    let cut = HEADER_AT + 4;
    if on && !state {
        out.splice(cut..cut, FLAG);
        out[SIZE_BYTE] = ON;
    } else if !on && state {
        out.drain(cut..cut + 2);
        out[SIZE_BYTE] = OFF;
    }
    if let Some(b) = out[10..15].iter_mut().find(|b| **b != 0xFF) {
        *b += 1;
    }
    Some(out)
}

/// Ligada agora? `None` se não deu para ler.
pub fn state() -> Option<bool> {
    registry::binary(registry::HKCU, KEY, "Data").and_then(|d| is_on(&d))
}

/// Liga/desliga. `false` quando não deu (aí o certo é abrir as Configurações).
pub fn set_on(on: bool) -> bool {
    registry::binary(registry::HKCU, KEY, "Data").and_then(|d| toggled(&d, on)).is_some_and(|new| registry::set_binary(registry::HKCU, KEY, "Data", &new))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off() -> Vec<u8> {
        let mut d = vec![0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x05, 0, 0, 0, 0x2A, 0x2B, 0x0E, OFF];
        d.extend(HEADER);
        d.extend([0xD0, 0x0A, 0x02, 0xC6]);
        d
    }

    #[test]
    fn toggles_blob() {
        let data = off();
        assert_eq!(is_on(&data), Some(false));
        let on = toggled(&data, true).unwrap();
        assert_eq!(is_on(&on), Some(true));
        assert_eq!(on.len(), data.len() + 2);
        assert_eq!(on[11], 0x06); // carimbo subiu (o byte 10 já era 0xFF)
        let back = toggled(&on, false).unwrap();
        assert_eq!(is_on(&back), Some(false));
        assert_eq!(back.len(), data.len());
        assert_eq!(is_on(&[0u8; 10]), None);
        assert_eq!(toggled(&[1, 2, 3], true), None);
    }
}
