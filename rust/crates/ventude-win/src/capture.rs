//! Foto da tela (GDI) para o conta-gotas e o OCR: a tela é "congelada" numa imagem e a escolha
//! acontece por cima dela.

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};

/// Pixels BGRA de cima para baixo.
#[derive(Clone)]
pub struct Shot {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Shot {
    /// Cor (R, G, B) no ponto da tela (pixels físicos).
    pub fn pixel(&self, sx: i32, sy: i32) -> Option<(u8, u8, u8)> {
        let (x, y) = (sx - self.x, sy - self.y);
        if x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height {
            return None;
        }
        let o = (y as usize * self.width as usize + x as usize) * 4;
        Some((self.bgra[o + 2], self.bgra[o + 1], self.bgra[o]))
    }

    /// Recorte (coordenadas da tela) em BGRA.
    pub fn crop(&self, sx: i32, sy: i32, w: u32, h: u32) -> Option<Shot> {
        let x0 = (sx - self.x).max(0) as u32;
        let y0 = (sy - self.y).max(0) as u32;
        let w = w.min(self.width.saturating_sub(x0));
        let h = h.min(self.height.saturating_sub(y0));
        if w == 0 || h == 0 {
            return None;
        }
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in y0..y0 + h {
            let start = ((row * self.width + x0) * 4) as usize;
            out.extend_from_slice(&self.bgra[start..start + (w * 4) as usize]);
        }
        Some(Shot { x: self.x + x0 as i32, y: self.y + y0 as i32, width: w, height: h, bgra: out })
    }

    /// RGBA (para mostrar na tela).
    pub fn rgba(&self) -> Vec<u8> {
        let mut out = self.bgra.clone();
        for p in out.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        out
    }
}

/// Copia um retângulo da tela (pixels físicos, coordenadas da área de trabalho virtual).
pub fn grab(x: i32, y: i32, width: u32, height: u32) -> Option<Shot> {
    if width == 0 || height == 0 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width as i32, height as i32);
        let old = SelectObject(memory, bitmap.into());
        let copied = BitBlt(memory, 0, 0, width as i32, height as i32, Some(screen), x, y, SRCCOPY | CAPTUREBLT).is_ok();
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (width * height * 4) as usize];
        let lines = if copied { GetDIBits(memory, bitmap, 0, height, Some(bgra.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS) } else { 0 };
        SelectObject(memory, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        (lines > 0).then_some(Shot { x, y, width, height, bgra })
    }
}

/// "#RRGGBB".
pub fn hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_and_pixel() {
        let mut bgra = Vec::new();
        for i in 0..16u8 {
            bgra.extend_from_slice(&[i, 0, 200, 255]);
        }
        let shot = Shot { x: 100, y: 50, width: 4, height: 4, bgra };
        assert_eq!(shot.pixel(101, 50), Some((200, 0, 1)));
        assert_eq!(shot.pixel(99, 50), None);
        let part = shot.crop(102, 52, 10, 10).unwrap();
        assert_eq!((part.width, part.height, part.x), (2, 2, 102));
        assert_eq!(part.bgra[0], 10);
        assert_eq!(hex(255, 0, 16), "#FF0010");
    }
}
