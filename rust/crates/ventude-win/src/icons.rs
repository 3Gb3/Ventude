//! Ícones e miniaturas reais do Windows (`IShellItemImageFactory`), numa thread STA própria.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::core::{HSTRING, Interface};

use crate::com::ComApartment;

/// Pixels RGBA pré-multiplicados (o formato do `HBITMAP` do Shell e do `Image` do Slint).
#[derive(Debug, Clone)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Só o ícone (rápido).
    Icon,
    /// Miniatura se houver (fotos, vídeos, PDF); senão o ícone.
    Thumbnail,
    /// Só a miniatura (falha se o arquivo não tiver).
    ThumbnailOnly,
}

/// Ícone/miniatura de um caminho, pasta, `shell:AppsFolder\AppID` ou qualquer nome que o Shell
/// entenda. Precisa de COM inicializado na thread.
pub fn image_for(target: &str, size: u32, mode: Mode) -> Option<Rgba> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(target), None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let flags = match mode {
            Mode::Icon => SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            Mode::Thumbnail => SIIGBF_RESIZETOFIT,
            Mode::ThumbnailOnly => SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT,
        };
        let size = SIZE { cx: size as i32, cy: size as i32 };
        let bitmap = factory.GetImage(size, flags).ok()?;
        let out = bitmap_rgba(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        out
    }
}

pub(crate) unsafe fn bitmap_rgba(bitmap: HBITMAP) -> Option<Rgba> {
    unsafe {
        let mut info = BITMAP::default();
        if GetObjectW(HGDIOBJ(bitmap.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _)) == 0 {
            return None;
        }
        let (w, h) = (info.bmWidth, info.bmHeight.abs());
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // de cima para baixo
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr() as *mut _), &mut header, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        if lines == 0 {
            return None;
        }
        let opaque = pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0);
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2); // BGRA -> RGBA
            if opaque {
                p[3] = 255;
            } else {
                // Alguns ícones vêm com cor acima da transparência (não pré-multiplicados de verdade):
                // a mistura do Slint conta com cor <= alfa.
                let a = p[3];
                p[0] = p[0].min(a);
                p[1] = p[1].min(a);
                p[2] = p[2].min(a);
            }
        }
        Some(Rgba { width: w as u32, height: h as u32, pixels })
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    /// Quem pediu decide o que fazer com a resposta (chave do cache: extensão, caminho...).
    pub key: String,
    pub target: String,
    pub size: u32,
    pub mode: Mode,
}

struct Queue {
    items: Mutex<Vec<Request>>,
    ready: Condvar,
}

/// Fila de ícones: uma thread STA carrega e devolve pelo `callback`. O último pedido sai primeiro
/// (o que acabou de aparecer na tela) e `clear` descarta o que ficou para trás ao trocar de pasta.
#[derive(Clone)]
pub struct IconWorker {
    queue: Arc<Queue>,
}

impl IconWorker {
    pub fn spawn(callback: impl Fn(Request, Option<Rgba>) + Send + 'static) -> Self {
        let queue = Arc::new(Queue { items: Mutex::new(Vec::new()), ready: Condvar::new() });
        let worker = queue.clone();
        thread::Builder::new()
            .name("ventude-icons".into())
            .spawn(move || {
                let _com = ComApartment::sta();
                loop {
                    let req = {
                        let mut items = worker.items.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(req) = items.pop() {
                                break req;
                            }
                            items = worker.ready.wait(items).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let mut image = image_for(&req.target, req.size, req.mode);
                    if image.is_none() && req.mode == Mode::Thumbnail {
                        image = image_for(&req.target, req.size, Mode::Icon);
                    }
                    callback(req, image);
                }
            })
            .expect("thread de ícones");
        Self { queue }
    }

    pub fn request(&self, req: Request) {
        let mut items = self.queue.items.lock().unwrap_or_else(|e| e.into_inner());
        items.retain(|r| r.key != req.key);
        items.push(req);
        self.queue.ready.notify_one();
    }

    pub fn clear(&self) {
        self.queue.items.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_real_icons() {
        let _com = ComApartment::sta();
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let icon = image_for(&windir, 32, Mode::Icon).expect("ícone da pasta do Windows");
        assert!(icon.width >= 32 && icon.pixels.len() == (icon.width * icon.height * 4) as usize);
        assert!(icon.pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        assert!(icon.pixels.as_chunks::<4>().0.iter().all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        assert!(image_for(r"C:\nao\existe\mesmo.txt", 32, Mode::Icon).is_none());
    }
}
