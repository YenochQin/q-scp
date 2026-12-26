#!/usr/bin/env python3
"""Build the Linux archive and optionally repackage its exact payload for pacman."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "packaging/linux"
TARGET = ROOT / "target"
TRIPLE = "x86_64-unknown-linux-gnu"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
DIST = ROOT / "target/dist" / VERSION
NAME = f"q-scp-{VERSION}-linux-x86_64"
ARCH_VERSION = VERSION.replace("-rc.", "rc")
EPOCH = int(os.environ.get("SOURCE_DATE_EPOCH", time.time()))


def checksum(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def notices(packages):
    # Some workspace members omit the shared license in their published tarball.
    shared = {"awaitable-error": "awaitable", "openssh-sftp-protocol-error": "openssh-sftp-client",
              "xim-ctext": "zed-xim", "xim-parser": "zed-xim"}
    roots = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
    index = ["q-scp · Rust dependency notices",
             "Linux Cargo resolution including build and test dependencies.",
             "A reference to a shared text identifies the crate supplying it.", ""]
    texts = {}
    for pkg in sorted(packages, key=lambda p: (p["name"], p["version"])):
        name = pkg["name"]
        if name == "q-scp":
            continue
        root = Path(pkg["manifest_path"]).parent
        files = [f for f in sorted(root.iterdir()) if f.is_file() and
                 f.name.lower().startswith(("license", "licence", "copying", "notice", "copyright"))]
        source = name
        if not files:
            source = "cpui" if name.startswith("accesskit") else shared[name]
            files = [roots[source] / "LICENSE"]
        refs = []
        for file in files:
            text = file.read_text(encoding="utf8").strip()
            number = texts.setdefault(text, len(texts) + 1)
            refs.append(f"{source}/{file.name} [{number}]")
        index.extend([f"{name} {pkg['version']} | {pkg['license']} | {pkg['repository'] or ''}",
                      ", ".join(pkg["authors"]), ", ".join(refs), ""])
    index.extend(f"[{n}]\n{text}\n" for text, n in texts.items())
    return "\n".join(index)


def build():
    if not re.fullmatch(r"\d+\.\d+\.\d+(-rc\.\d+)?", VERSION):
        raise SystemExit("Unsupported release version")
    if f"host: {TRIPLE}" not in subprocess.check_output(["rustc", "-vV"], text=True):
        raise SystemExit(f"Build on {TRIPLE}")
    env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), CARGO_ENCODED_RUSTFLAGS="\x1f".join([
        "-Ctarget-cpu=x86-64", f"--remap-path-prefix={Path.home()}=/build",
        f"--remap-path-prefix={ROOT}=/build/q-scp"]))
    subprocess.run(["cargo", "build", "--release", "--offline", "--locked"], env=env, check=True)
    binary = TARGET / "release/q-scp"
    symbols = subprocess.check_output(["readelf", "--version-info", binary], text=True)
    version = max(tuple(map(int, v.split("."))) for v in re.findall(r"GLIBC_([0-9.]+)", symbols))
    if version > (2, 43):
        raise SystemExit(f"Review glibc requirement before packaging {version}")
    if subprocess.check_output([binary, "--version"], text=True).strip() != f"q-scp {VERSION}":
        raise SystemExit("Version mismatch")
    metadata = subprocess.check_output(["cargo", "metadata", "--offline", "--locked",
                                        "--format-version", "1", "--filter-platform", TRIPLE])
    return binary, notices(json.loads(metadata)["packages"])


def populate(root, binary, licenses):
    files = {
        "bin/q-scp": binary,
        "share/applications/q-scp.desktop": ASSETS / "q-scp.desktop",
        "share/icons/hicolor/scalable/apps/q-scp.svg": ASSETS / "q-scp.svg",
        "share/icons/hicolor/128x128/apps/q-scp.png": ASSETS / "q-scp.png",
        "share/doc/q-scp/README.md": ROOT / "README.md",
        "share/doc/q-scp/DEVELOPMENT_PLAN.md": ROOT / "DEVELOPMENT_PLAN.md",
    }
    for name in ("user-guide.md", "release.md", "known-issues.md", "validation.md", "m5-benchmarks.csv"):
        files[f"share/doc/q-scp/docs/{name}"] = ROOT / "docs" / name
    for dest, src in files.items():
        (root / dest).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, root / dest)
    out = root / "share/licenses/q-scp/THIRD_PARTY_NOTICES.txt"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(licenses)
    manifest = {str(p.relative_to(root)): checksum(p) for p in sorted(root.rglob("*")) if p.is_file()}
    (root / "payload.json").write_text(json.dumps(manifest, indent=2) + "\n")
    shutil.copyfile(ASSETS / "install.py", root / "install.py")
    shutil.copyfile(ROOT / "docs/user-guide.md", root / "INSTALL.md")
    subprocess.run(["desktop-file-validate", root / "share/applications/q-scp.desktop"], check=True)


def archive(root):
    def normalize(info):
        info.mtime = EPOCH
        info.uid = info.gid = 0
        info.uname = info.gname = "root"
        info.mode = 0o755 if info.isdir() or info.name.endswith(("/bin/q-scp", "/install.py")) else 0o644
        return info

    path = root.parent / f"{NAME}.tar.gz"
    with path.open("wb") as f, gzip.GzipFile(filename="", fileobj=f, mode="wb", mtime=EPOCH) as gz:
        with tarfile.open(fileobj=gz, mode="w") as tar:
            tar.add(root, arcname=NAME, filter=normalize)
    return path


def private_buildinfo(package, work):
    """Do not distribute the developer's home path or complete workstation inventory."""
    original = subprocess.check_output(["zstd", "-qdc", package])
    result = work / "filtered.tar"
    with tarfile.open(fileobj=io.BytesIO(original)) as src, tarfile.open(result, "w") as dst:
        # Retain declared runtime packages and packaging tools. The build report
        # records the actual Rust toolchain independently of the package manager.
        pkginfo = src.extractfile(".PKGINFO").read().decode()
        keep = {"pacman", "glibc", "libgcc", "zstd", "libarchive", "fakeroot", "python",
                "desktop-file-utils", "rust", "rustup", "gcc", "binutils"}
        keep.update(re.findall(r"^depend = ([a-z0-9._+-]+)", pkginfo, re.MULTILINE))
        lines = src.extractfile(".BUILDINFO").read().decode().splitlines()
        clean = []
        for line in lines:
            key, _, value = line.partition(" = ")
            if key in ("builddir", "startdir"):
                line = f"{key} = /build/q-scp"
            if key == "installed" and value.rsplit("-", 3)[0] not in keep:
                continue
            clean.append(line)
        info = ("\n".join(clean) + "\n").encode()
        mtree = gzip.decompress(src.extractfile(".MTREE").read()).decode()
        row = f"./.BUILDINFO time={EPOCH}.0 size={len(info)} sha256digest={hashlib.sha256(info).hexdigest()}"
        mtree, count = re.subn(r"^\./\.BUILDINFO .*", row, mtree, flags=re.MULTILINE)
        if count != 1:
            raise SystemExit("Unsupported makepkg MTREE format")
        changed = {".BUILDINFO": info, ".MTREE": gzip.compress(mtree.encode(), mtime=0)}
        for member in src.getmembers():
            if member.name in changed:
                data = changed[member.name]
                member.size = len(data)
                dst.addfile(member, io.BytesIO(data))
            else:
                dst.addfile(member, src.extractfile(member) if member.isfile() else None)
    with package.open("wb") as out:
        subprocess.run(["zstd", "-q", "-T1", "-9", "-c", result], stdout=out, check=True)


def arch_package(portable):
    work = portable.parent / "arch"
    work.mkdir()
    shutil.copyfile(portable, work / portable.name)
    recipe = (ROOT / "packaging/arch/PKGBUILD.in").read_text()
    for key, value in {"ROOT": NAME, "ARCH_VERSION": ARCH_VERSION, "ARCHIVE": portable.name,
                       "SHA256": checksum(portable)}.items():
        recipe = recipe.replace(f"@{key}@", value)
    (work / "PKGBUILD").write_text(recipe)
    home = work / "home"
    home.mkdir()
    env = dict(HOME=str(home), LANG="C.UTF-8", PATH="/usr/bin", PKGEXT=".pkg.tar.zst",
               PACKAGER="q-scp local build <noreply@localhost.invalid>", SOURCE_DATE_EPOCH=str(EPOCH))
    subprocess.run(["makepkg", "--nosign", "--nocolor"], cwd=work, env=env, check=True)
    package = work / f"q-scp-{ARCH_VERSION}-1-x86_64.pkg.tar.zst"
    private_buildinfo(package, work)
    subprocess.run(["pacman", "-Qip", package], check=True)
    return [work / "PKGBUILD", package]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--arch", action="store_true", help="also run makepkg without installing")
    args = parser.parse_args()
    os.chdir(ROOT)
    binary, licenses = build()
    DIST.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=TARGET) as work:
        root = Path(work) / NAME
        populate(root, binary, licenses)
        portable = archive(root)
        artifacts = [portable]
        if args.arch:
            artifacts.extend(arch_package(portable))
        sums = Path(work) / ("SHA256SUMS" if args.arch else "SHA256SUMS-portable")
        sums.write_text("".join(f"{checksum(f)}  {f.name}\n" for f in artifacts))
        for file in artifacts + [sums]:
            dest = DIST / file.name
            os.replace(file, dest)
            print(dest)


if __name__ == "__main__":
    main()
