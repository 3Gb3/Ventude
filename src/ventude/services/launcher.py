"""Abrir apps, pastas, arquivos e sites fixados."""

from __future__ import annotations

import logging
import os
import re
import subprocess
import sys
import webbrowser
from collections.abc import Callable
from pathlib import Path
from urllib.parse import urlsplit

log = logging.getLogger(__name__)

APP_SUFFIXES = {".exe", ".lnk", ".url", ".bat", ".cmd", ".appref-ms", ".msc"}


def normalize_url(raw: str) -> str:
    raw = raw.strip()
    if not raw:
        return ""
    if "://" not in raw:
        raw = "https://" + raw
    parts = urlsplit(raw)
    if parts.scheme not in ("http", "https") or "." not in (parts.hostname or ""):
        return ""
    return raw


def kind_for(path: str) -> str:
    p = Path(path)
    if p.is_dir():
        return "folder"
    return "app" if p.suffix.lower() in APP_SUFFIXES else "file"


def default_label(target: str, kind: str) -> str:
    if kind == "url":
        host = urlsplit(target).hostname or target
        return host.removeprefix("www.").split(".")[0].capitalize()
    p = Path(target)
    return (p.stem if p.suffix else p.name) or str(p)


def is_valid(kind: str, target: str) -> bool:
    if kind == "url":
        return bool(normalize_url(target))
    if kind in ("uwp", "system"):
        return bool(target.strip())
    return Path(target).exists()


MISSING = "O caminho não existe mais."


_APP_ID = re.compile(r"^[\w.-]+![\w.-]+$|^[\w-]+(\.[\w-]+){2,}$")


def looks_like_app_id(target: str) -> bool:
    """AppUserModelID de app da Loja/MSIX ("Claude_pzs8sxrjxfjjc!Claude", "Microsoft.Windows.Explorer"):
    sem barra nem unidade, então não é caminho. Abre por shell:AppsFolder."""
    return bool(_APP_ID.match(target.strip()))


def open_target(kind: str, target: str) -> tuple[bool, str]:
    """Abre qualquer coisa que a busca, os fixados e os atalhos guardam: url, app da Loja (uwp),
    item do sistema (ms-settings:, shell:...) ou caminho."""
    try:
        if kind == "url":
            webbrowser.open(target)
            return True, ""
        if kind == "system" or target.lower().startswith(("shell:", "ms-settings:")):
            if sys.platform == "win32":
                os.startfile(target)  # type: ignore[attr-defined]
                return True, ""
        if kind == "uwp" or (not Path(target).exists() and looks_like_app_id(target)):
            subprocess.Popen(["explorer.exe", f"shell:AppsFolder\\{target}"])  # noqa: S603, S607
            return True, ""
        if not Path(target).exists():
            return False, MISSING
        if Path(target).is_dir():
            from ventude.services import explorer

            own = explorer.open_folder(target)
            if own is not None:
                return own
        if sys.platform == "win32":
            os.startfile(target)  # type: ignore[attr-defined]
        else:  # pragma: no cover
            subprocess.Popen(["xdg-open", target])
    except OSError as exc:
        log.exception("Falha ao abrir %s", target)
        return False, str(exc)
    return True, ""


def open_or_find(
    kind: str,
    target: str,
    label: str,
    find_app: Callable[[str], object | None] | None = None,
    retarget: Callable[[str, str, str], None] | None = None,
) -> tuple[bool, str, str, str]:
    """Como `open_target`, mas um app fixado cujo atalho sumiu (o app se atualizou, mudou de pasta ou
    virou pacote da Loja) é procurado pelo nome entre os apps instalados, aberto e consertado.
    Devolve (ok, erro, tipo, alvo) com o tipo/alvo que de fato abriram."""
    ok, error = open_target(kind, target)
    if ok or error != MISSING or kind not in ("app", "file") or find_app is None:
        return ok, error, kind, target
    found = find_app(label) or find_app(default_label(target, kind))
    path = str(getattr(found, "path", "") or "")
    if not path or path.lower() == target.lower():
        return ok, error, kind, target
    new_kind = "uwp" if getattr(found, "kind", "") == "uwp" else "app"
    ok, error = open_target(new_kind, path)
    if not ok:
        return ok, error, kind, target
    log.info("%s mudou de lugar: %s -> %s", label, target, path)
    if retarget is not None:
        retarget(target, new_kind, path)
    return True, "", new_kind, path


def open_url(url: str) -> None:
    webbrowser.open(url)
