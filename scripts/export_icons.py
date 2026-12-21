"""Exporta os ícones de traço do Ventude (ui/icons.py) para SVGs soltos, usados pela versão em Rust.

Uso: uv run python scripts/export_icons.py
Os arquivos saem brancos; o Slint pinta com `colorize`.
"""

from __future__ import annotations

from pathlib import Path

from ventude.ui.icons import PATHS

OUT = Path(__file__).resolve().parents[1] / "rust" / "assets" / "icons"


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for name, body in PATHS.items():
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24" fill="none" '
            'stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">'
            f"{body.replace('currentColor', '#FFFFFF')}</svg>\n"
        )
        (OUT / f"{name}.svg").write_text(svg, encoding="utf-8")
    print(f"{len(PATHS)} ícones em {OUT}")


if __name__ == "__main__":
    main()
