"""Test-only sshd ForceCommand. Never evaluates SSH_ORIGINAL_COMMAND."""
import os
import sys
import time
from pathlib import Path

root = Path(sys.argv[1])
mode = (root / 'mode').read_text()
command = os.environ.get("SSH_ORIGINAL_COMMAND", "")
if command.startswith("internal-sftp") or command == "sftp":
    os.execl("/usr/lib/ssh/sftp-server", "sftp-server", "-d", str(root / "data"))
if command.startswith("sh -c "):
    if mode == "missing":
        sys.exit(69)
    directory = Path(os.fsdecode(sys.stdin.buffer.readline().rstrip(b"\n"))).resolve()
    if not directory.is_relative_to(root):
        sys.exit(70)
    info = directory.stat()
    print("/other-namespace" if mode == "mismatch" else directory)
    print(info.st_size, int(info.st_mtime), info.st_uid, info.st_gid)
    print("rsync  version 3.2.7  protocol version 31")
    sys.exit(0)
if command.startswith("rsync --server"):
    (root / "started").write_text("yes")
    if mode == "wait":
        time.sleep(4)
    sys.exit(23)
sys.exit(1)
