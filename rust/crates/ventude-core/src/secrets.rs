//! Segredos protegidos com o DPAPI do Windows (só o seu usuário consegue ler). Compatível com os
//! blobs gravados pela versão em Python (mesmas flags, sem entropia extra).

use base64_lite::{decode, encode};

const PLAIN: &[u8] = b"plain:";

#[derive(Debug)]
pub struct SecretError;

impl std::fmt::Display for SecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("segredo ilegível")
    }
}

impl std::error::Error for SecretError {}

pub fn protect(text: &str) -> Vec<u8> {
    #[cfg(windows)]
    {
        if let Ok(blob) = dpapi(text.as_bytes(), true) {
            return blob;
        }
    }
    let mut out = PLAIN.to_vec();
    out.extend_from_slice(encode(text.as_bytes()).as_bytes());
    out
}

pub fn unprotect(blob: &[u8]) -> Result<String, SecretError> {
    if let Some(rest) = blob.strip_prefix(PLAIN) {
        let raw = decode(std::str::from_utf8(rest).map_err(|_| SecretError)?).ok_or(SecretError)?;
        return String::from_utf8(raw).map_err(|_| SecretError);
    }
    #[cfg(windows)]
    {
        let raw = dpapi(blob, false)?;
        String::from_utf8(raw).map_err(|_| SecretError)
    }
    #[cfg(not(windows))]
    Err(SecretError)
}

#[cfg(windows)]
fn dpapi(data: &[u8], encrypt: bool) -> Result<Vec<u8>, SecretError> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let result = if encrypt {
            CryptProtectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        };
        result.map_err(|_| SecretError)?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Ok(bytes)
    }
}

/// Base64 mínimo (padrão, com `=`), para o formato `plain:` de fora do Windows.
mod base64_lite {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(data: &[u8]) -> String {
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(text.len() / 4 * 3);
        let mut buf = 0u32;
        let mut bits = 0;
        for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
            if c == b'=' {
                break;
            }
            let v = ALPHABET.iter().position(|&a| a == c)? as u32;
            buf = (buf << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
                buf &= (1 << bits) - 1;
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let blob = protect("sk-ant-segredo");
        assert_eq!(unprotect(&blob).unwrap(), "sk-ant-segredo");
        assert_eq!(unprotect(b"plain:b2zDoQ==").unwrap(), "olá");
        assert_eq!(base64_lite::encode("olá".as_bytes()), "b2zDoQ==");
    }
}
