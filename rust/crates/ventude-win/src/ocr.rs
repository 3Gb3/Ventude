//! Reconhecimento de texto (OCR) com o próprio Windows (Windows.Media.Ocr), sem dependências extras.
//! Usa os idiomas de OCR instalados (Configurações > Hora e idioma > Idioma). Roda numa thread de
//! trabalho: nunca chame da interface.

use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

/// Regiões pequenas ficam maiores (o OCR erra menos); as enormes, menores (limite do Windows).
fn prepare(bgra: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let max = OcrEngine::MaxImageDimension().unwrap_or(10_000);
    let shortest = width.min(height).max(1) as f32;
    let longest = width.max(height).max(1) as f32;
    let mut factor = if shortest < 60.0 { (60.0 / shortest).min(3.0) } else { 1.0 };
    if longest * factor > max as f32 {
        factor = max as f32 / longest;
    }
    if (factor - 1.0).abs() < 0.01 {
        return (bgra.to_vec(), width, height);
    }
    let (nw, nh) = (((width as f32 * factor) as u32).max(1), ((height as f32 * factor) as u32).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let sy = ((y as f32 / factor) as u32).min(height - 1);
        for x in 0..nw {
            let sx = ((x as f32 / factor) as u32).min(width - 1);
            let s = ((sy * width + sx) * 4) as usize;
            let d = ((y * nw + x) * 4) as usize;
            out[d..d + 4].copy_from_slice(&bgra[s..s + 4]);
        }
    }
    (out, nw, nh)
}

/// Texto da imagem BGRA. O erro já vem explicado em português.
pub fn recognize(bgra: &[u8], width: u32, height: u32) -> Result<String, String> {
    let _com = crate::com::ComApartment::mta();
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| "Nenhum idioma de OCR instalado no Windows (Configurações > Idioma).".to_string())?;
    let (pixels, w, h) = prepare(bgra, width, height);
    let fail = |e: windows_core::Error| format!("O Windows não conseguiu ler o texto ({}).", e.message());
    let buffer = CryptographicBuffer::CreateFromByteArray(&pixels).map_err(fail)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w as i32, h as i32).map_err(fail)?;
    let result = engine.RecognizeAsync(&bitmap).map_err(fail)?.join().map_err(fail)?;
    let mut lines = Vec::new();
    for line in result.Lines().map_err(fail)? {
        lines.push(line.Text().map_err(fail)?.to_string_lossy());
    }
    Ok(lines.join("\n").trim().to_string())
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DeleteDC, DeleteObject, HGDIOBJ, SelectObject,
        SetBkColor, SetTextColor, TextOutW,
    };
    use windows::Win32::Foundation::COLORREF;
    use windows::core::w;

    /// Escreve um texto num bitmap (GDI) e lê de volta com o OCR do Windows.
    #[test]
    #[ignore = "precisa de um idioma de OCR instalado no Windows"]
    fn reads_rendered_text() {
        let (width, height) = (520i32, 90i32);
        let pixels = unsafe {
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, HGDIOBJ(bitmap.0));
            std::ptr::write_bytes(bits as *mut u8, 255, (width * height * 4) as usize);
            let font = CreateFontW(48, 0, 0, 0, 600, 0, 0, 0, Default::default(), Default::default(), Default::default(), Default::default(), 0, w!("Segoe UI"));
            let old_font = SelectObject(dc, HGDIOBJ(font.0));
            SetBkColor(dc, COLORREF(0x00FF_FFFF));
            SetTextColor(dc, COLORREF(0));
            let text: Vec<u16> = "Ventude 2026".encode_utf16().collect();
            let _ = TextOutW(dc, 16, 16, &text);
            let pixels = std::slice::from_raw_parts(bits as *const u8, (width * height * 4) as usize).to_vec();
            SelectObject(dc, old_font);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(dc);
            pixels
        };
        let text = super::recognize(&pixels, width as u32, height as u32).unwrap();
        assert!(text.contains("Ventude"), "{text}");
    }
}
