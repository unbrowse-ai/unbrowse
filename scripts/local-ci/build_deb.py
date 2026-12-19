#!/usr/bin/env python3
"""Pure-Python Debian (.deb) packager for macOS cross-builds (no dpkg-deb required).

Matches .github/scripts/package-linux-deb.sh layout byte-for-structure:
  /opt/unbrowse/{unbrowse-node,unb,agent-browser,unbrowse-window}
  /usr/bin/{unbrowse-node,unb,unbrowse-window,unbrowse} -> /opt/unbrowse/*
  /usr/share/applications/unbrowse.desktop
  /usr/share/icons/hicolor/1024x1024/apps/unbrowse.png
  /usr/share/doc/unbrowse/README.md
"""

import argparse
import io
import os
import tarfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def build_deb(version: str, deb_arch: str, bin_dir: Path, window_bin: Path, out_deb: Path) -> None:
    deb_version = version.replace("-", "~")
    mtime = int(time.time())

    data_buf = io.BytesIO()
    total_bytes = 0
    with tarfile.open(fileobj=data_buf, mode="w:gz", format=tarfile.GNU_FORMAT) as tf:
        def add_dir(arcname: str) -> None:
            ti = tarfile.TarInfo(name=arcname)
            ti.type = tarfile.DIRTYPE
            ti.mode = 0o755
            ti.uid = 0
            ti.gid = 0
            ti.uname = "root"
            ti.gname = "root"
            ti.mtime = mtime
            tf.addfile(ti)

        def add_file(src: Path, arcname: str, mode: int) -> None:
            nonlocal total_bytes
            raw = src.read_bytes()
            total_bytes += len(raw)
            ti = tarfile.TarInfo(name=arcname)
            ti.size = len(raw)
            ti.mode = mode
            ti.uid = 0
            ti.gid = 0
            ti.uname = "root"
            ti.gname = "root"
            ti.mtime = mtime
            tf.addfile(ti, io.BytesIO(raw))

        def add_symlink(target: str, arcname: str) -> None:
            ti = tarfile.TarInfo(name=arcname)
            ti.type = tarfile.SYMTYPE
            ti.linkname = target
            ti.mode = 0o777
            ti.uid = 0
            ti.gid = 0
            ti.uname = "root"
            ti.gname = "root"
            ti.mtime = mtime
            tf.addfile(ti)

        for d in (
            "./",
            "./opt/",
            "./opt/unbrowse/",
            "./usr/",
            "./usr/bin/",
            "./usr/share/",
            "./usr/share/applications/",
            "./usr/share/icons/",
            "./usr/share/icons/hicolor/",
            "./usr/share/icons/hicolor/1024x1024/",
            "./usr/share/icons/hicolor/1024x1024/apps/",
            "./usr/share/doc/",
            "./usr/share/doc/unbrowse/",
        ):
            add_dir(d)

        for p in ("unbrowse-node", "unb", "agent-browser"):
            add_file(bin_dir / p, f"./opt/unbrowse/{p}", 0o755)
        add_file(window_bin, "./opt/unbrowse/unbrowse-window", 0o755)
        add_file(ROOT / "README.md", "./usr/share/doc/unbrowse/README.md", 0o644)
        for p in ("unbrowse-node", "unb", "unbrowse-window"):
            add_symlink(f"/opt/unbrowse/{p}", f"./usr/bin/{p}")
        add_symlink("/opt/unbrowse/unb", "./usr/bin/unbrowse")
        add_file(ROOT / ".github/installers/linux/unbrowse.desktop", "./usr/share/applications/unbrowse.desktop", 0o644)
        add_file(ROOT / "unbrowse-node/app/icons/icon.png", "./usr/share/icons/hicolor/1024x1024/apps/unbrowse.png", 0o644)

    data_bytes = data_buf.getvalue()
    installed_kb = max(1, (total_bytes + 1023) // 1024)

    control_txt = (
        f"Package: unbrowse\n"
        f"Version: {deb_version}\n"
        f"Architecture: {deb_arch}\n"
        f"Maintainer: Unbrowse <hello@unbrowse.ai>\n"
        f"Installed-Size: {installed_kb}\n"
        f"Depends: libc6 (>= 2.35)\n"
        f"Recommends: libgtk-4-1, libsecret-1-0, zenity | kdialog\n"
        f"Section: net\n"
        f"Priority: optional\n"
        f"Homepage: https://unbrowse.ai\n"
        f"Description: Unbrowse node, window and browser\n"
        f" The node serves the agent API and MCP on 127.0.0.1:7788 and learns each\n"
        f" site's own API calls; the window watches the node, makes agent keys and\n"
        f" approves payments. Start Unbrowse from the app menu, or run unbrowse-node.\n"
    ).encode("utf-8")

    ctrl_buf = io.BytesIO()
    with tarfile.open(fileobj=ctrl_buf, mode="w:gz", format=tarfile.GNU_FORMAT) as tf:
        ti = tarfile.TarInfo(name="./control")
        ti.size = len(control_txt)
        ti.mode = 0o644
        ti.uid = 0
        ti.gid = 0
        ti.uname = "root"
        ti.gname = "root"
        ti.mtime = mtime
        tf.addfile(ti, io.BytesIO(control_txt))
    ctrl_bytes = ctrl_buf.getvalue()

    def ar_entry(name: str, payload: bytes) -> bytes:
        hdr = f"{name:<16}{mtime:<12}0     0     100644  {len(payload):<10}`\n".encode("ascii")
        assert len(hdr) == 60
        pad = b"\n" if len(payload) % 2 == 1 else b""
        return hdr + payload + pad

    out_deb.parent.mkdir(parents=True, exist_ok=True)
    with out_deb.open("wb") as f:
        f.write(b"!<arch>\n")
        f.write(ar_entry("debian-binary", b"2.0\n"))
        f.write(ar_entry("control.tar.gz", ctrl_bytes))
        f.write(ar_entry("data.tar.gz", data_bytes))

    print(f"BUILT {out_deb} ({os.path.getsize(out_deb) / 1e6:.1f} MB)")


def main() -> int:
    ap = argparse.ArgumentParser(description="Build an Unbrowse .deb archive on macOS without dpkg-deb.")
    ap.add_argument("--version", required=True)
    ap.add_argument("--arch", required=True, choices=["amd64", "arm64"])
    ap.add_argument("--bin-dir", required=True)
    ap.add_argument("--window-bin", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    build_deb(args.version, args.arch, Path(args.bin_dir), Path(args.window_bin), Path(args.out))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
