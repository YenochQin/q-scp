"""Build an isolated development bundle, without touching /Applications."""
import argparse
import os
from pathlib import Path
import platform
import plistlib
import shutil
import struct
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]
TRIPLE = "aarch64-apple-darwin"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
MINIMUM = "13.0"


def bundle(binary, parent):
    # Use a fresh location, so repeated runs cannot overwrite another build.
    parent.mkdir(parents=True, exist_ok=True)
    app = Path(tempfile.mkdtemp(prefix="M9 ", dir=parent)) / "q-scp.app"
    contents = app / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    (contents / "Resources").mkdir()
    shutil.copy2(binary, contents / "MacOS/q-scp")
    # ic07 is a 128x128 PNG representation in the macOS icon container.
    png = (ROOT / "packaging/linux/q-scp.png").read_bytes()
    if png[:8] != b"\x89PNG\r\n\x1a\n" or struct.unpack_from(">II", png, 16) != (128, 128):
        raise ValueError("Expected the 128 px application icon")
    icns = struct.pack(">4sI4sI", b"icns", len(png) + 16, b"ic07", len(png) + 8)
    (contents / "Resources/q-scp.icns").write_bytes(icns + png)
    info = dict(
        CFBundleDevelopmentRegion="zh_CN",
        CFBundleDisplayName="q-scp",
        CFBundleName="q-scp",
        CFBundleExecutable="q-scp",
        CFBundleIdentifier="org.q-scp.desktop",
        CFBundleInfoDictionaryVersion="6.0",
        CFBundlePackageType="APPL",
        CFBundleIconFile="q-scp.icns",
        CFBundleShortVersionString=VERSION.split("-")[0],
        CFBundleVersion=VERSION.split("-")[0],
        LSMinimumSystemVersion=MINIMUM,
        NSHighResolutionCapable=True,
        NSPrincipalClass="NSApplication",
    )
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    return app


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--smoke", action="store_true", help="also launch both demo instances")
    args = parser.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise SystemExit("Requires native Apple Silicon macOS")
    env = dict(os.environ, MACOSX_DEPLOYMENT_TARGET=MINIMUM, CARGO_TARGET_DIR=str(ROOT / "target"))

    def run(*cmd):
        subprocess.run(cmd, env=env, cwd=ROOT, check=True)

    run("sw_vers")
    run("xcrun", "--show-sdk-version")
    run("rustc", "-vV")
    run("cargo", "tree", "--locked", "--depth", "1", "--target", TRIPLE)
    run("cargo", "build", "--locked", "--target", TRIPLE, "--release", "--bin", "q-scp")
    binary = ROOT / "target" / TRIPLE / "release/q-scp"
    run("lipo", "-verify_arch", "arm64", binary)
    deployment = subprocess.check_output(["xcrun", "vtool", "-show-build", binary], text=True)
    print(deployment)
    if not any(line.split() == ["minos", MINIMUM] for line in deployment.splitlines()):
        raise RuntimeError("unexpected Mach-O minimum system version")
    app = bundle(binary, ROOT / "target/macos")
    run("plutil", "-lint", app / "Contents/Info.plist")
    run("codesign", "--force", "--sign", "-", "--timestamp=none", app)
    run("codesign", "--verify", "--strict", app)
    print(app, flush=True)
    if args.smoke:
        run("cargo", "run", "--locked", "--target", TRIPLE, "--example", "macos_smoke", "--", app)


if __name__ == "__main__":
    main()
