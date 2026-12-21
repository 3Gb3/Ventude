"""Explorador de arquivos do Ventude (Rust, `rust/apps/ventude-explorer`).

Quando o executável existe e a opção está ligada em Configurações, "Mostrar na pasta" e abrir
pastas usam ele; senão, o Explorador do Windows, como antes.
"""

from __future__ import annotations

import logging
import os
import subprocess
import sys
from pathlib import Path

log = logging.getLogger(__name__)

EXE = "ventude-explorer.exe"
CREATE_NO_WINDOW = 0x08000000

_enabled = True
_found: str | None = None
_searched = False


def configure(enabled: bool) -> None:
    """Segue a opção "Explorador do Ventude" das Configurações."""
    global _enabled
    _enabled = bool(enabled)


def _candidates() -> list[Path]:
    places: list[Path] = []
    override = os.environ.get("VENTUDE_EXPLORER")
    if override:
        places.append(Path(override))
    if getattr(sys, "frozen", False):  # instalado: ao lado do Ventude.exe
        places.append(Path(sys.executable).resolve().parent / EXE)
    # Desenvolvimento: o build do Rust dentro do repositório.
    root = Path(__file__).resolve().parents[3]
    places.append(root / "rust" / "target" / "release" / EXE)
    places.append(root / "rust" / "target" / "debug" / EXE)
    return places


def find() -> str | None:
    """Caminho do executável (procurado uma vez), ou None."""
    global _found, _searched
    if not _searched:
        _searched = True
        _found = next((str(p) for p in _candidates() if p.is_file()), None)
        if _found:
            log.info("Explorador do Ventude: %s", _found)
    return _found


def available() -> bool:
    return sys.platform == "win32" and find() is not None


def active() -> bool:
    return _enabled and available()


def _spawn(args: list[str]) -> tuple[bool, str]:
    exe = find()
    if not exe:
        return False, "O explorador do Ventude não está instalado."
    try:
        subprocess.Popen([exe, *args], creationflags=CREATE_NO_WINDOW, close_fds=True)  # noqa: S603
    except OSError as exc:
        log.exception("Falha ao abrir o explorador do Ventude")
        return False, str(exc)
    return True, ""


def reveal(path: str) -> tuple[bool, str] | None:
    """Abre a pasta do arquivo com ele selecionado. None: use o Explorador do Windows."""
    if not active() or not path:
        return None
    target = os.path.normpath(path)
    if not os.path.exists(target):
        return None
    return _spawn(["--select", target])


def open_folder(path: str) -> tuple[bool, str] | None:
    """Abre uma pasta. None: use o Explorador do Windows."""
    if not active() or not path or not os.path.isdir(path):
        return None
    return _spawn([os.path.normpath(path)])
