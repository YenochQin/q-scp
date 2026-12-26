"""Run the M8 volume checks inside two disposable, user-mounted APFS images."""
import os
from pathlib import Path
import platform
import plistlib
import subprocess
import tempfile


def run_contract(name, env):
    case = f"platform::fs_tests::{name}_apfs_contract"
    result = subprocess.run(["cargo", "test", "--locked", "--target", "aarch64-apple-darwin",
                             "--bin", "q-scp", case, "--", "--ignored", "--exact", "--nocapture"],
                            env=env, text=True, stdout=subprocess.PIPE)
    print(result.stdout, flush=True)
    result.check_returncode()
    if "1 passed" not in result.stdout:
        raise RuntimeError(f"{case} was not executed")


def check_volume(base, sensitive):
    filesystem = "Case-sensitive APFS" if sensitive else "APFS"
    image = base / "fixture.sparseimage"
    mount = base / "root" / "volume"
    mount.mkdir(parents=True)
    try:
        subprocess.run(["hdiutil", "create", "-type", "SPARSE", "-size", "256m",
                        "-fs", filesystem, "-volname", "q-scp-M8", image], check=True)
        subprocess.run(["hdiutil", "attach", "-nobrowse", "-owners", "on",
                        "-mountpoint", mount, image], check=True)
        try:
            info = plistlib.loads(subprocess.check_output(["diskutil", "info", "-plist", mount]))
            if info.get("FilesystemType") != "apfs" or Path(info["MountPoint"]).resolve() != mount:
                raise RuntimeError("expected a private APFS mount")
            env = dict(os.environ, Q_SCP_TEST_VOLUME=str(mount),
                       Q_SCP_CASE_SENSITIVE=str(int(sensitive)))
            run_contract("mounted", env)
        finally:
            subprocess.run(["hdiutil", "detach", mount], check=True)
        mount.mkdir(exist_ok=True)
        run_contract("detached", env)
        print(f"PASS {filesystem} volume checks", flush=True)
    finally:
        # Never recurse into a mount if a previous step failed.
        if not mount.is_mount():
            (mount.parent / "pending.json").unlink(missing_ok=True)
            if mount.exists():
                mount.rmdir()
            mount.parent.rmdir()
            image.unlink(missing_ok=True)
            base.rmdir()


if __name__ == "__main__":
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise SystemExit("Requires native Apple Silicon macOS")
    for case_sensitive in (False, True):
        check_volume(Path(tempfile.mkdtemp(prefix="q-scp-m8-")).resolve(), case_sensitive)
