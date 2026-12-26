#!/usr/bin/env python3
"""Per-user installation. Run from the unpacked q-scp Linux archive."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import sys
import tempfile

ROOT = Path(__file__).resolve().parent
HOME = Path.home()
DATA = Path(os.environ.get("XDG_DATA_HOME", ""))
if not DATA.is_absolute():
    DATA = HOME / ".local/share"
BINARY = HOME / ".local/bin/q-scp"
MANIFEST = DATA / "q-scp/installed.json"


def desktop(content):
    # Desktop Entry string escaping is applied after Exec argument quoting.
    path = str(BINARY)
    if any(ord(c) < 32 for c in path):
        raise ValueError("安装路径含控制字符")
    escaped = "".join(("\\" if c in '\\"$`' else "") + c for c in path)
    escaped = escaped.replace("\\", "\\\\").replace("%", "%%")
    return content.replace(b"Exec=q-scp", f'Exec="{escaped}"'.encode())


def digest(data):
    return hashlib.sha256(data).hexdigest()


def atomic(path, data, mode):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        temp = Path(f.name)
        try:
            f.write(data)
            f.flush()
            os.fchmod(f.fileno(), mode)
            os.fsync(f.fileno())
            os.replace(temp, path)
        finally:
            temp.unlink(missing_ok=True)


def destinations():
    # The installed manifest contains digests only. Never use its keys as paths.
    for rel, expected in json.loads((ROOT / "payload.json").read_text()).items():
        sub = Path(rel)
        if sub.is_absolute() or ".." in sub.parts:
            raise ValueError("包内路径无效")
        if rel == "bin/q-scp":
            target = BINARY
        elif rel.startswith(("share/doc/q-scp/", "share/licenses/q-scp/")) or rel in (
            "share/applications/q-scp.desktop",
            "share/icons/hicolor/scalable/apps/q-scp.svg",
            "share/icons/hicolor/128x128/apps/q-scp.png",
        ):
            target = DATA / sub.relative_to("share")
        else:
            raise ValueError(f"未知组件 {rel}")
        data = (ROOT / sub).read_bytes()
        if digest(data) != expected:
            raise ValueError(f"包内文件校验失败 {rel}")
        if rel.endswith(".desktop"):
            data = desktop(data)
        yield rel, target, data


def main():
    parser = argparse.ArgumentParser(description="为当前 Linux 用户安装 q-scp")
    parser.add_argument("--uninstall", action="store_true", help="卸载，保留导航和恢复记录")
    args = parser.parse_args()
    if os.geteuid() == 0:
        raise ValueError("请以普通用户运行，不要使用 sudo")
    if not args.uninstall:
        libc, version = platform.libc_ver()
        if (sys.platform != "linux" or platform.machine() != "x86_64"
                or libc != "glibc" or tuple(map(int, version.split(".")[:2])) < (2, 43)):
            raise ValueError("此二进制包需要 Linux x86_64、glibc 2.43 或更高版本，请改用源码构建")
    if MANIFEST.is_symlink():
        raise ValueError("安装记录不能是符号链接")
    previous = json.loads(MANIFEST.read_text()) if MANIFEST.exists() else {}
    files = list(destinations())
    if not files or not any(path == BINARY for _, path, _ in files):
        raise ValueError("安装包不完整")
    for rel, path, _ in files:
        if path.is_symlink() or (path.exists() and (
                not path.is_file() or previous.get(rel) != digest(path.read_bytes()))):
            raise ValueError(f"发现非本程序安装或已修改的文件，已停止操作 {path}")
    if args.uninstall:
        for rel, path, _ in files:
            if rel in previous:
                path.unlink(missing_ok=True)
        MANIFEST.unlink(missing_ok=True)
        print("已卸载 q-scp，用户状态已保留")
    else:
        for _, path, data in files:
            atomic(path, data, 0o755 if path == BINARY else 0o644)
        atomic(MANIFEST, json.dumps({rel: digest(d) for rel, _, d in files}).encode(), 0o600)
        print(f"已安装 {BINARY}，可从应用菜单打开 q-scp")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as exc:
        sys.exit(f"q-scp · {exc}")
