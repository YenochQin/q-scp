#!/usr/bin/env python3
"""Validate the actual distribution files, without installing into the host."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
DIST = ROOT / "target/dist" / VERSION
NAME = f"q-scp-{VERSION}-linux-x86_64"
ARCH = DIST / f"q-scp-{VERSION.replace('-rc.', 'rc')}-1-x86_64.pkg.tar.zst"


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(*cmd, env, code=0, cwd=None, timeout=30):
    result = subprocess.run(cmd, env=env, cwd=cwd or env["HOME"], timeout=timeout,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    check(result.returncode == code, f"{cmd[0]} exit={result.returncode}\n{result.stdout[-1800:]}")
    return result.stdout


def clean(home):
    home.mkdir(mode=0o700)
    return dict(HOME=str(home), LANG="C.UTF-8", PATH="/usr/bin", TMPDIR=str(home),
                XDG_STATE_HOME=str(home / ".state"), XDG_CONFIG_HOME=str(home / ".config"),
                XDG_DATA_HOME=str(home / ".data"), XDG_CACHE_HOME=str(home / ".cache"))


def probe(binary, env, tmp):
    check(run(binary, "--version", env=env).strip() == f"q-scp {VERSION}", "wrong executable")
    check("--demo" in run(binary, "--help", env=env), "missing CLI help")
    check("Wayland" in run(binary, env=env, code=1), "missing graphical session not explained")
    check("用法" in run(binary, "--unknown", env=env, code=1), "bad argument silently accepted")
    empty = tmp / "no-tools"
    empty.mkdir()
    no_tools = dict(env, PATH=str(empty))
    report = run(binary, "--check", env=no_tools, code=1)
    check("openssh" in report and "未找到本机 rsync" in report, "missing tools not reported")
    (empty / "ssh").symlink_to("/usr/bin/ssh")
    report = run(binary, "--check", env=no_tools)
    check("ssh 可用" in report and "未找到本机 rsync" in report, "optional rsync blocks SSH")
    check("rsync 已找到" in run(binary, "--check", env=env), "full dependency check")
    check(not Path(env["XDG_STATE_HOME"]).exists(), "CLI probe changed navigation state")


def pacman(work, env, manifest):
    # The dependency set is checked against the real package database read-only.
    # A separate empty root and database get the actual install/remove transactions.
    root = work / "pacman-root"
    db = root / "var/lib/pacman"
    for d in (db, root / "hooks", root / "cache", root / "gnupg"):
        d.mkdir(parents=True)
    config = work / "pacman.conf"
    config.write_text("[options]\nArchitecture = x86_64\nSigLevel = Optional\n")
    package_info = run("bsdtar", "-xOf", ARCH, ".PKGINFO", env=env)
    deps = [line.split(" = ", 1)[1] for line in package_info.splitlines() if line.startswith("depend = ")]
    check("openssh" in deps and "rsync" not in deps, "wrong dependency classification")
    run("pacman", "-T", *deps, env=env)
    info = subprocess.check_output(["bsdtar", "-xOf", ARCH, ".BUILDINFO"])
    mtree = gzip.decompress(subprocess.check_output(["bsdtar", "-xOf", ARCH, ".MTREE"]))
    check(hashlib.sha256(info).hexdigest().encode() in mtree, "invalid BUILDINFO digest")
    check(b"builddir = /build/q-scp" in info and b"/home/" not in info, "private build path")
    common = ["--root", root, "--dbpath", db, "--config", config, "--cachedir", root / "cache",
              "--hookdir", root / "hooks", "--logfile", root / "pacman.log", "--gpgdir", root / "gnupg"]
    transaction = ["fakeroot", "--", "pacman", *common, "--noconfirm", "--noscriptlet"]
    run(*transaction, "-Udd", ARCH, env=env)
    for name, expected in manifest.items():
        installed = root / "usr" / name
        check(hashlib.sha256(installed.read_bytes()).hexdigest() == expected, f"Arch differs: {name}")
    run("desktop-file-validate", root / "usr/share/applications/q-scp.desktop", env=env)
    run(root / "usr/bin/q-scp", "--check", env=env)
    check(not any((root / "usr" / name).is_symlink() for name in manifest), "unexpected symlink")
    run(*transaction, "-R", "q-scp", env=env)
    check(all(not (root / "usr" / name).exists() for name in manifest), "incomplete Arch removal")
    print("PASS pacman dependency check and isolated install, payload comparison, removal")


def desktop_session(work, env, binary, desktop):
    # All display and bus variables come from this new private KWin session.
    session = work / "session"
    session.mkdir(mode=0o700)
    test = session / "desktop.py"
    shutil.copyfile(ROOT / "scripts/desktop-smoke.py", test)
    gui = dict(env, XDG_RUNTIME_DIR=str(session), XDG_SESSION_TYPE="wayland",
               QT_QPA_PLATFORM="offscreen", LIBGL_ALWAYS_SOFTWARE="1",
               Q_SCP_BINARY=str(binary), Q_SCP_DESKTOP=str(desktop))
    command = ["dbus-run-session", "--", "kwin_wayland", "--virtual", "--width", "1440",
               "--height", "900", "--no-lockscreen", "--no-global-shortcuts",
               "--no-kactivities", "--exit-with-session", f"/usr/bin/python3 {test}"]
    result = subprocess.run(command, cwd=session, env=gui, timeout=85, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    lines = result.stdout.splitlines()
    for line in lines:
        if line.startswith("PASS "):
            print(line)
    check(result.returncode == 0 and "PASS desktop end-to-end" in lines, result.stdout[-3000:])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--desktop", action="store_true", help="also test in an isolated KWin desktop")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="q-scp-verify-", dir="/tmp") as folder:
        work = Path(folder)
        env = clean(work / "Clean User")
        home = Path(env["HOME"])
        run("sha256sum", "-c", "SHA256SUMS", env=env, cwd=DIST)
        with tarfile.open(DIST / f"{NAME}.tar.gz") as archive:
            archive.extractall(work, filter="data")
        tree = work / NAME
        manifest = json.loads((tree / "payload.json").read_text())
        binary_bytes = (tree / "bin/q-scp").read_bytes()
        check(binary_bytes == (ROOT / "target/release/q-scp").read_bytes(), "release binary mismatch")
        check(os.fsencode(ROOT) not in binary_bytes and os.fsencode(Path.home()) not in binary_bytes,
              "private build path in binary")
        check("not found" not in run("ldd", tree / "bin/q-scp", env=env), "unresolved shared library")
        probe(tree / "bin/q-scp", env, work)
        print("PASS checksums, version, help, headless failure and missing SSH/rsync handling")
        pacman(work, env, manifest)
        install = [sys.executable, tree / "install.py"]
        binary = home / ".local/bin/q-scp"
        entry = home / ".data/applications/q-scp.desktop"
        binary.parent.mkdir(parents=True)
        binary.write_text("unmanaged")
        run(*install, env=env, code=1)
        check(binary.read_text() == "unmanaged" and not entry.exists(), "overwrote unrelated file")
        binary.unlink()
        run(*install, env=env)
        run(*install, env=env)
        run("desktop-file-validate", entry, env=env)
        check(f'Exec="{binary}"' in entry.read_text(), "absolute desktop Exec missing")
        check(binary.read_bytes() == (tree / "bin/q-scp").read_bytes(), "binary changed during installation")
        check((home / ".data/icons/hicolor/scalable/apps/q-scp.svg").is_file(), "missing icon")
        print("PASS non-root installation, update, desktop entry and unmanaged-file protection")
        if args.desktop:
            desktop_session(work, env, binary, entry)
        state = home / ".state/q-scp"
        state.mkdir(mode=0o700, parents=True, exist_ok=True)
        marker = state / "keep"
        marker.write_text("keep")
        content = entry.read_bytes()
        entry.write_bytes(content + b"\n# local edit\n")
        run(*install, "--uninstall", env=env, code=1)
        check(binary.exists() and entry.read_bytes() != content, "modified desktop entry was discarded")
        entry.write_bytes(content)
        run(*install, "--uninstall", env=env)
        check(not binary.exists() and not entry.exists() and marker.read_text() == "keep", "unsafe removal")
        print("PASS non-root uninstall preserves user state")


if __name__ == "__main__":
    main()
