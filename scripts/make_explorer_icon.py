"""Gera o ícone do Explorador do Ventude (Rust): a pasta no degradê do tornadinho, em Tinta.

Uso: uv run python scripts/make_explorer_icon.py
Sai em rust/apps/ventude-explorer/icon/: explorer.ico (16 a 256 px, PNG por dentro) e
explorer.png (256 px, para o ícone da janela).
"""

from __future__ import annotations

import os
import struct
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtCore import QBuffer, QByteArray, QIODevice, QPointF, QRectF, Qt  # noqa: E402
from PySide6.QtGui import QColor, QGuiApplication, QImage, QLinearGradient, QPainter, QPainterPath, QPen  # noqa: E402

OUT = Path(__file__).resolve().parents[1] / "rust" / "apps" / "ventude-explorer" / "icon"
SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
ACCENT, SKY = QColor("#6EE7B7"), QColor("#38BDF8")


def rounded(rect: QRectF, radius: float) -> QPainterPath:
    path = QPainterPath()
    path.addRoundedRect(rect, radius, radius)
    return path


def folder(x: float, y: float, w: float, h: float, r: float) -> tuple[QPainterPath, QPainterPath]:
    """Contorno de trás (com a aba) e a frente da pasta."""
    tab_w, tab_h = w * 0.42, h * 0.16
    back = QPainterPath()
    back.moveTo(x + r, y)
    back.lineTo(x + tab_w - r * 0.6, y)
    back.quadTo(x + tab_w, y, x + tab_w + tab_h * 0.55, y + tab_h * 0.75)
    back.lineTo(x + tab_w + tab_h * 0.8, y + tab_h)
    back.lineTo(x + w - r, y + tab_h)
    back.quadTo(x + w, y + tab_h, x + w, y + tab_h + r)
    back.lineTo(x + w, y + h - r)
    back.quadTo(x + w, y + h, x + w - r, y + h)
    back.lineTo(x + r, y + h)
    back.quadTo(x, y + h, x, y + h - r)
    back.lineTo(x, y + r)
    back.quadTo(x, y, x + r, y)
    front = rounded(QRectF(x, y + h * 0.30, w, h * 0.70), r)
    return back, front


def paint(size: int) -> QImage:
    img = QImage(size, size, QImage.Format.Format_ARGB32_Premultiplied)
    img.fill(Qt.GlobalColor.transparent)
    p = QPainter(img)
    p.setRenderHint(QPainter.RenderHint.Antialiasing)
    s = size / 64.0
    small = size < 28

    # Fundo em Tinta, como o ícone do Ventude.
    box = QRectF(0, 0, size, size)
    bg = QLinearGradient(0, 0, 0, size)
    bg.setColorAt(0.0, QColor("#1A1E25"))
    bg.setColorAt(1.0, QColor("#0C0D10"))
    p.fillPath(rounded(box, 15.0 * s), bg)
    if size >= 32:
        p.setPen(QPen(QColor(255, 255, 255, 26), max(1.0, s)))
        p.drawPath(rounded(box.adjusted(0.5, 0.5, -0.5, -0.5), 15.0 * s))

    # Pasta no degradê verde -> azul.
    if small:
        x, y, w, h = 9.0 * s, 13.0 * s, 46.0 * s, 38.0 * s
    else:
        x, y, w, h = 12.0 * s, 15.5 * s, 40.0 * s, 33.0 * s
    back, front = folder(x, y, w, h, 4.0 * s)
    grad = QLinearGradient(0, y, 0, y + h)
    grad.setColorAt(0.0, ACCENT)
    grad.setColorAt(1.0, SKY)
    back_color = QLinearGradient(0, y, 0, y + h)
    back_color.setColorAt(0.0, QColor(ACCENT).darker(165))
    back_color.setColorAt(1.0, QColor(SKY).darker(165))
    p.setPen(Qt.PenStyle.NoPen)
    p.fillPath(back, back_color)
    p.fillPath(front, grad)
    if not small:
        # Duas voltas do tornadinho na frente da pasta.
        p.setPen(QPen(QColor(12, 13, 16, 150), 3.2 * s, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap))
        for cy, half, dx in ((y + h * 0.56, 10.0, 0.0), (y + h * 0.78, 5.5, 2.5)):
            cx = x + w / 2 + dx * s
            line = QPainterPath(QPointF(cx - half * s, cy + 0.6 * s))
            line.quadTo(QPointF(cx, cy - 1.2 * s), QPointF(cx + half * s, cy - 0.6 * s))
            p.drawPath(line)
    p.end()
    return img


def png_bytes(img: QImage) -> bytes:
    data = QByteArray()
    buf = QBuffer(data)
    buf.open(QIODevice.OpenModeFlag.WriteOnly)
    img.save(buf, "PNG")
    return bytes(data.data())


def main() -> None:
    _app = QGuiApplication([])
    OUT.mkdir(parents=True, exist_ok=True)
    images = [(size, png_bytes(paint(size))) for size in SIZES]
    # ICO com PNG dentro (Windows Vista+): cabeçalho, diretório e os PNGs.
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, blobs = b"", b""
    for size, data in images:
        dim = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset + len(blobs))
        blobs += data
    (OUT / "explorer.ico").write_bytes(header + entries + blobs)
    (OUT / "explorer.png").write_bytes(images[-1][1])
    print(f"{len(images)} tamanhos em {OUT}")


if __name__ == "__main__":
    main()
