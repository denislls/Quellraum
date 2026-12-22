#!/usr/bin/env python3
"""
Lädt portable Laufzeiten für den All-in-One-Build von Quellraum herunter:
  - Python 3.12 (astral-sh/python-build-standalone, install_only_stripped)
  - Java 21 LTS (Eclipse Adoptium Temurin JDK)
  - C++20       (Zig Toolchain mit integriertem Clang/LLVM + libc++)

Aufruf:
  python3 scripts/fetch_runtimes.py macos-arm64
  python3 scripts/fetch_runtimes.py macos-x64
  python3 scripts/fetch_runtimes.py windows-x64
  python3 scripts/fetch_runtimes.py linux-x64
  python3 scripts/fetch_runtimes.py auto
"""

import json
import os
import platform
import shutil
import stat
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "src-tauri" / "runtimes"
UA = {"User-Agent": "Quellraum-Builder/5.0"}

TARGETS = {
    "macos-arm64": {
        "py_triple": "aarch64-apple-darwin",
        "jdk_os": "mac",
        "jdk_arch": "aarch64",
        "zig_key": "aarch64-macos",
        "is_win": False,
    },
    "macos-x64": {
        "py_triple": "x86_64-apple-darwin",
        "jdk_os": "mac",
        "jdk_arch": "x64",
        "zig_key": "x86_64-macos",
        "is_win": False,
    },
    "windows-x64": {
        "py_triple": "x86_64-pc-windows-msvc",
        "jdk_os": "windows",
        "jdk_arch": "x64",
        "zig_key": "x86_64-windows",
        "is_win": True,
    },
    "linux-x64": {
        "py_triple": "x86_64-unknown-linux-gnu",
        "jdk_os": "linux",
        "jdk_arch": "x64",
        "zig_key": "x86_64-linux",
        "is_win": False,
    },
}


def detect_host_target() -> str:
    sys_name = platform.system().lower()
    mach = platform.machine().lower()
    is_arm = mach in ("arm64", "aarch64")
    if sys_name == "darwin":
        return "macos-arm64" if is_arm else "macos-x64"
    if sys_name == "windows":
        return "windows-x64"
    return "linux-x64"


def http_json(url: str):
    headers = dict(UA)
    tok = os.environ.get("GITHUB_TOKEN")
    if tok and "api.github.com" in url:
        headers["Authorization"] = f"Bearer {tok}"
    req = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(req, timeout=60) as resp:
        return json.loads(resp.read().decode("utf-8"))


def download_file(url: str, dest: Path) -> None:
    print(f"  -> Lade herunter: {url}")
    req = urllib.request.Request(url, headers=UA)
    with urllib.request.urlopen(req, timeout=300) as resp, open(dest, "wb") as out:
        shutil.copyfileobj(resp, out, length=1024 * 1024)
    size_mb = dest.stat().st_size / (1024 * 1024)
    print(f"     Gespeichert ({size_mb:.1f} MB)")


def extract_archive(archive: Path, dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    name = archive.name.lower()
    if name.endswith(".zip"):
        with zipfile.ZipFile(archive, "r") as zf:
            zf.extractall(dest)
    else:
        with tarfile.open(archive, "r:*") as tf:
            tf.extractall(dest)


def ensure_executable(path: Path) -> None:
    if path.exists() and os.name != "nt":
        mode = path.stat().st_mode
        path.chmod(mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def pick_single_root(folder: Path) -> Path:
    entries = [p for p in folder.iterdir() if not p.name.startswith(".")]
    if len(entries) == 1 and entries[0].is_dir():
        return entries[0]
    return folder


def fetch_python(cfg: dict, tmp: Path) -> None:
    print("\n[1/3] Portable Python 3.12 (python-build-standalone) ...")
    rel = http_json("https://api.github.com/repos/astral-sh/python-build-standalone/releases/latest")
    triple = cfg["py_triple"]
    assets = rel.get("assets", [])

    def find_asset(ver_prefix: str, flavor: str):
        for a in assets:
            n = a.get("name", "")
            if n.startswith(ver_prefix) and triple in n and flavor in n and n.endswith(".tar.gz"):
                return a["browser_download_url"], n
        return None

    chosen = (
        find_asset("cpython-3.12.", "install_only_stripped")
        or find_asset("cpython-3.12.", "install_only")
        or find_asset("cpython-3.13.", "install_only_stripped")
        or find_asset("cpython-3.13.", "install_only")
    )
    if not chosen:
        raise RuntimeError(f"Kein passendes Python-Build für {triple} gefunden.")
    url, fname = chosen
    arc = tmp / fname
    download_file(url, arc)

    ex_dir = tmp / "py_extract"
    extract_archive(arc, ex_dir)
    src_root = pick_single_root(ex_dir)

    target_dir = OUT_DIR / "python"
    if target_dir.exists():
        shutil.rmtree(target_dir)
    shutil.move(str(src_root), str(target_dir))

    # Unnötige Großdateien entfernen (Tests / Idle / Tcl-Docs) um Installer klein zu halten
    for junk in ["lib/python3.12/test", "lib/python3.13/test", "Lib/test", "share"]:
        jp = target_dir / junk
        if jp.exists():
            shutil.rmtree(jp, ignore_errors=True)

    py_bin = target_dir / ("python.exe" if cfg["is_win"] else "bin/python3")
    if not py_bin.exists():
        raise RuntimeError(f"Python-Binary nicht gefunden: {py_bin}")
    ensure_executable(py_bin)
    print(f"  OK: {py_bin}")


def fetch_java(cfg: dict, tmp: Path) -> None:
    print("\n[2/3] Portable Java 21 LTS (Eclipse Adoptium Temurin JDK) ...")
    os_name = cfg["jdk_os"]
    arch = cfg["jdk_arch"]
    ext = "zip" if cfg["is_win"] else "tar.gz"
    url = f"https://api.adoptium.net/v3/binary/latest/21/ga/{os_name}/{arch}/jdk/hotspot/normal/eclipse"
    arc = tmp / f"temurin21.{ext}"
    download_file(url, arc)

    ex_dir = tmp / "jdk_extract"
    extract_archive(arc, ex_dir)
    root = pick_single_root(ex_dir)
    # macOS-Tarball entpackt nach jdk-21.../Contents/Home
    if (root / "Contents" / "Home" / "bin").exists():
        root = root / "Contents" / "Home"

    target_dir = OUT_DIR / "java"
    if target_dir.exists():
        shutil.rmtree(target_dir)
    shutil.move(str(root), str(target_dir))

    # Nur Dokumentations-/Quellcode-Ballast entfernen (~55 MB Ersparnis); javac & java bleiben voll funktionsfähig
    for junk in ["lib/src.zip", "man", "demo", "sample"]:
        jp = target_dir / junk
        if jp.is_dir():
            shutil.rmtree(jp, ignore_errors=True)
        elif jp.exists():
            jp.unlink()

    javac = target_dir / "bin" / ("javac.exe" if cfg["is_win"] else "javac")
    java = target_dir / "bin" / ("java.exe" if cfg["is_win"] else "java")
    if not (javac.exists() and java.exists()):
        raise RuntimeError(f"JDK-Binaries nicht gefunden: {javac} / {java}")
    ensure_executable(javac)
    ensure_executable(java)
    print(f"  OK: {javac}")


def fetch_zig(cfg: dict, tmp: Path) -> None:
    print("\n[3/3] Portable C++20 Toolchain (Zig c++) ...")
    idx = http_json("https://ziglang.org/download/index.json")
    # Neueste stabile Release-Version wählen (nicht "master")
    stable_vers = [k for k in idx.keys() if k != "master" and isinstance(idx[k], dict)]
    if not stable_vers:
        raise RuntimeError("Keine stabile Zig-Version im Download-Index gefunden.")
    ver = stable_vers[0]
    zkey = cfg["zig_key"]
    entry = idx[ver].get(zkey)
    if not entry or "tarball" not in entry:
        raise RuntimeError(f"Kein Zig-Paket für {zkey} in Version {ver} gefunden.")
    url = entry["tarball"]
    fname = url.rsplit("/", 1)[-1]
    arc = tmp / fname
    download_file(url, arc)

    ex_dir = tmp / "zig_extract"
    extract_archive(arc, ex_dir)
    root = pick_single_root(ex_dir)

    target_dir = OUT_DIR / "zig"
    if target_dir.exists():
        shutil.rmtree(target_dir)
    shutil.move(str(root), str(target_dir))

    # Nur Doku entfernen, lib/ unbedingt komplett behalten!
    doc_dir = target_dir / "doc"
    if doc_dir.exists():
        shutil.rmtree(doc_dir, ignore_errors=True)

    zig_bin = target_dir / ("zig.exe" if cfg["is_win"] else "zig")
    if not zig_bin.exists():
        raise RuntimeError(f"Zig-Binary nicht gefunden: {zig_bin}")
    ensure_executable(zig_bin)
    print(f"  OK: {zig_bin} (Zig {ver})")


def main() -> None:
    arg = sys.argv[1] if len(sys.argv) > 1 else "auto"
    target = detect_host_target() if arg == "auto" else arg
    if target not in TARGETS:
        raise SystemExit(f"Unbekanntes Ziel '{target}'. Erlaubt: {', '.join(TARGETS)} oder auto")

    cfg = TARGETS[target]
    print(f"=== Quellraum All-in-One Runtimes für {target} ===")
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    (OUT_DIR / ".keep").write_text("bundled runtimes directory\n", encoding="utf-8")

    with tempfile.TemporaryDirectory(prefix="quellraum_rt_") as td:
        tmp = Path(td)
        fetch_python(cfg, tmp)
        fetch_java(cfg, tmp)
        fetch_zig(cfg, tmp)

    total_mb = sum(p.stat().st_size for p in OUT_DIR.rglob("*") if p.is_file()) / (1024 * 1024)
    print(f"\nFertig! Alle 3 portablen Laufzeiten liegen in {OUT_DIR} ({total_mb:.1f} MB unkomprimiert).")


if __name__ == "__main__":
    main()
