"""Private KWin/XWayland child of verify-release.py. Never attach to a user display."""
import ctypes as c
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import struct
import select
import time


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def wait_for(predicate, label, seconds=8):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        result = predicate()
        if result:
            return result
        time.sleep(.08)
    raise RuntimeError(f"timeout: {label}")


def command(*args):
    return subprocess.check_output(args, text=True, timeout=5, stderr=subprocess.STDOUT)


binary = Path(os.environ["Q_SCP_BINARY"])
entry = Path(os.environ["Q_SCP_DESKTOP"])
runtime = Path(os.environ["XDG_RUNTIME_DIR"])
home = Path.home()
check(runtime == Path(__file__).resolve().parent and runtime.name == "session"
      and runtime.parent.name.startswith("q-scp-verify-") and home.parent == runtime.parent
      and home.name == "Clean User" and os.environ["WAYLAND_DISPLAY"] == "wayland-0",
      "this script only runs on the verification desktop")
check(not (home / ".ssh").exists(), "unexpected pre-existing SSH configuration")
os.environ["TMPDIR"] = str(runtime)


def wayland_start():
    # Native Wayland and deliberately missing tools. Verify the installed program
    # survives the missing dependencies, publishes its app ID and draws a window.
    empty = runtime / "empty"
    empty.mkdir()
    env = dict(os.environ, PATH=str(empty), WAYLAND_DEBUG="client")
    env.pop("DISPLAY", None)
    with tempfile.TemporaryFile() as trace:
        process = subprocess.Popen([binary], env=env, stderr=trace)
        try:
            def rendered():
                check(process.poll() is None, "Wayland window failed to start")
                data = os.pread(trace.fileno(), 2**20, 0)
                return b'set_app_id("q-scp")' in data and b'attach(wl_buffer' in data
            wait_for(rendered, "Wayland app ID and buffer")
            print("PASS native Wayland first frame without ssh", flush=True)
        finally:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=5)


def ssh_fixture():
    base = runtime / "ssh-test"
    base.mkdir(mode=0o700)
    for key in ["host", "client"]:
        command("ssh-keygen", "-q", "-N", "", "-t", "ed25519", "-f", base / key)
    data = base / "remote"
    data.mkdir()
    (base / "sshd.conf").write_text(f"""HostKey {base}/host
AuthorizedKeysFile {base}/client.pub
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
DisableForwarding yes
Subsystem sftp internal-sftp
ForceCommand internal-sftp -d {data}
""")
    (base / "known").write_text("fixture " + (base / "host.pub").read_text())
    (base / "client.conf").write_text(f"""Host fixture
    ProxyCommand /usr/bin/sshd -i -e -oLogLevel=ERROR -f {base}/sshd.conf
    IdentityFile {base}/client
    IdentitiesOnly yes
    IdentityAgent none
    UserKnownHostsFile {base}/known
    GlobalKnownHostsFile /dev/null
Host *
    BatchMode yes
    StrictHostKeyChecking yes
    ProxyCommand /usr/bin/false
""")
    # OpenSSH gets its home directory from passwd, so HOME alone is not enough.
    # Supply only the test configuration and forbid any non-fixture destination.
    wrapper = base / "ssh"
    wrapper.write_text("""#!/usr/bin/python3
import os, sys
if sys.argv[-4:] != ['-s', '--', 'fixture', 'sftp']:
    sys.exit(1)
os.execv('/usr/bin/ssh', ['ssh', '-F', os.path.join(os.path.dirname(__file__), 'client.conf'), *sys.argv[1:]])
""")
    wrapper.chmod(0o700)
    return base, data


class Desktop:
    def __init__(self):
        self.x = c.CDLL("libX11.so.6")
        self.xt = c.CDLL("libXtst.so.6")
        self.x.XOpenDisplay.restype = c.c_void_p
        self.display = c.c_void_p(self.x.XOpenDisplay(None))
        check(self.display.value, "XWayland not available")
        self.x.XDefaultRootWindow.restype = c.c_ulong
        self.root = self.x.XDefaultRootWindow(self.display)

    def locate(self):
        root, parent, count = c.c_ulong(), c.c_ulong(), c.c_uint()
        children = c.POINTER(c.c_ulong)()
        self.x.XQueryTree(self.display, self.root, c.byref(root), c.byref(parent),
                          c.byref(children), c.byref(count))
        handles = [hex(children[i]) for i in range(count.value)]
        self.x.XFree(children)
        for handle in handles:
            try:
                props = command("xprop", "-id", handle, "WM_CLASS", "_NET_WM_PID")
            except subprocess.CalledProcessError:
                continue
            match = re.search(r"_NET_WM_PID.*= (\d+)", props)
            if '"q-scp"' in props and match:
                self.pid = int(match.group(1))
                if Path(f"/proc/{self.pid}/exe").resolve() == binary.resolve():
                    self.window = int(handle, 16)
                    return True
        return False

    def start(self):
        subprocess.run(["/usr/bin/gio", "launch", entry], check=True, timeout=5,
                       env=dict(os.environ, PATH=str(runtime / "ssh-test")))
        wait_for(self.locate, "installed application launched via desktop entry")
        time.sleep(.4)
        self.x.XSetInputFocus(self.display, self.window, 1, 0)
        self.x.XSync(self.display, 0)

    def click(self, x, y):
        left, top, child = c.c_int(), c.c_int(), c.c_ulong()
        self.x.XTranslateCoordinates(self.display, self.window, self.root, 0, 0,
                                     c.byref(left), c.byref(top), c.byref(child))
        self.xt.XTestFakeMotionEvent(self.display, -1, x + left.value, y + top.value, 0)
        self.x.XSync(self.display, 0)
        time.sleep(.08)
        for down in (1, 0):
            self.xt.XTestFakeButtonEvent(self.display, 1, down, 0)
            self.x.XSync(self.display, 0)
            time.sleep(.09)

    def key(self, sym):
        code = self.x.XKeysymToKeycode(self.display, self.x.XStringToKeysym(sym.encode()))
        check(code != 0, sym)
        for down in (1, 0):
            self.xt.XTestFakeKeyEvent(self.display, code, down, 0)
        self.x.XSync(self.display, 0)
        time.sleep(.07)

    def paste(self):
        # The rootful virtual X server has no physical modifier state.
        class KeyEvent(c.Structure):
            _fields_ = [("type", c.c_int), ("serial", c.c_ulong), ("send_event", c.c_int),
                        ("display", c.c_void_p), ("window", c.c_ulong), ("root", c.c_ulong),
                        ("subwindow", c.c_ulong), ("time", c.c_ulong), ("coords", c.c_int * 4),
                        ("state", c.c_uint), ("keycode", c.c_uint), ("same_screen", c.c_int),
                        ("padding", c.c_long * 24)]
        code = self.x.XKeysymToKeycode(self.display, self.x.XStringToKeysym(b"v"))
        for kind in (2, 3):
            event = KeyEvent(type=kind, display=self.display, window=self.window, root=self.root,
                             state=4, keycode=code, same_screen=1)
            self.x.XSendEvent(self.display, self.window, 0, 0, c.byref(event))
            self.x.XSync(self.display, 0)
            time.sleep(.1)

    def close(self):
        class ClientMessage(c.Structure):
            _fields_ = [("type", c.c_int), ("serial", c.c_ulong), ("send_event", c.c_int),
                        ("display", c.c_void_p), ("window", c.c_ulong), ("message_type", c.c_ulong),
                        ("format", c.c_int), ("data", c.c_long * 5), ("padding", c.c_long * 24)]
        msg = ClientMessage(type=33, window=self.window, format=32)
        msg.message_type = self.x.XInternAtom(self.display, b"WM_PROTOCOLS", 0)
        msg.data[0] = self.x.XInternAtom(self.display, b"WM_DELETE_WINDOW", 0)
        self.x.XSendEvent(self.display, self.window, 0, 0, c.byref(msg))
        self.x.XSync(self.display, 0)
        wait_for(lambda: not self.locate(), "orderly close")


def main():
    wayland_start()
    # A dedicated, cookie-protected rootful server keeps test input inside this
    # virtual session, independent of the compositor's remote desktop portal.
    auth = runtime / "test.Xauthority"
    auth.write_bytes(struct.pack("!H", 65535) + b"".join(
        struct.pack("!H", len(s)) + s for s in (b"", b"", b"MIT-MAGIC-COOKIE-1", os.urandom(16))))
    auth.chmod(0o600)
    read, write = os.pipe()
    server = subprocess.Popen(["Xwayland", "-displayfd", str(write), "-noreset", "-nolisten",
                               "tcp", "-auth", auth, "-geometry", "1360x820", "-shm"],
                              pass_fds=(write,))
    os.close(write)
    try:
        check(select.select([read], [], [], 8)[0], "XWayland startup timed out")
        number = os.read(read, 32).strip().decode()
        check(number.isdigit(), "invalid XWayland display")
        os.environ.update(DISPLAY=":" + number, XAUTHORITY=str(auth))
        test_transfers()
    finally:
        os.close(read)
        server.terminate()
        server.wait(timeout=5)


def test_transfers():
    base, data = ssh_fixture()
    # Keep both displays so the installed launcher must align CPUI with X11.
    os.environ.pop("WAYLAND_SOCKET", None)
    os.environ.update(PATH=f"{base}:/usr/bin")
    local = home / "workspace"
    payload = local / "A-Payload"
    data = data / "projects"
    data.mkdir()
    config = home / ".config/q-scp/servers.json"
    config.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    config.write_text(json.dumps(dict(local_start="~/workspace", remote_start="~/projects",
                                      font_family="Noto Sans")))
    config.chmod(0o600)
    aliases = home / ".ssh/config"
    aliases.parent.mkdir(mode=0o700)
    aliases.write_text("Host fixture unused\n    HostName example.invalid\nHost *\n")
    (payload / "empty").mkdir(parents=True)
    (payload / ".hidden").write_bytes(b"hidden")
    contents = bytes(range(256)) * 1537
    (payload / "中文 file.bin").write_bytes(contents)
    (data / "result.txt").write_bytes(b"downloaded")
    desktop = Desktop()
    desktop.start()
    print("PASS installed menu launcher, executable and X11 WM_CLASS", flush=True)
    desktop.click(735, 136)
    time.sleep(.25)
    desktop.click(612, 177)
    desktop.click(640, 566)
    wait_for(lambda: len(json.loads(config.read_text()).get("servers", [])) == 1, "selective import")
    saved = json.loads(config.read_text())["servers"][0]
    check(saved["target"]["host"] == "fixture", "unexpected host saved")
    check("unused" in aliases.read_text() and "unused" not in config.read_text(), "alias selection")
    print("PASS selective import, original config preserved", flush=True)
    time.sleep(.25)
    desktop.click(708, 232)
    state = home / ".state/q-scp/navigation.json"
    wait_for(lambda: state.exists() and b"fixture" in state.read_bytes(), "SFTP login")
    time.sleep(.3)
    # Publish from a separate process so GTK can serve X11 selection requests
    # while the test drives the actual shortcut and the CPUI event loop.
    data = data / "new path"
    data.mkdir()
    (data.parent / "result.txt").rename(data / "result.txt")

    def paste_address(x, y, value):
        owner = subprocess.Popen(["/usr/bin/python3", "-c", """
import gi, sys
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk
clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
clipboard.set_text(sys.argv[1], -1)
Gdk.Display.get_default().sync()
print("ready", flush=True)
Gtk.main()
""", value], env=dict(os.environ, GDK_BACKEND="x11"), stdout=subprocess.PIPE)
        try:
            check(select.select([owner.stdout], [], [], 5)[0] and owner.stdout.readline() == b"ready\n",
                  "clipboard owner failed to start")
            desktop.click(x, y)
            desktop.paste()
        finally:
            owner.terminate()
            owner.wait(timeout=5)

    paste_address(1006, 167, "old-command")
    desktop.key("Escape")
    paste_address(1006, 167, "~/projects/new path/result.txt")
    desktop.key("Return")
    time.sleep(.5)
    desktop.key("F5")
    wait_for(lambda: (local / "result.txt").exists(), "F5 file download")
    check((local / "result.txt").read_bytes() == b"downloaded", "downloaded content")
    print("PASS pasted file selected and downloaded without clicking a row", flush=True)
    time.sleep(.5)
    desktop.click(90, 211)
    desktop.key("F5")
    uploaded = data / "A-Payload"
    wait_for(lambda: (uploaded / "empty").is_dir() and (uploaded / ".hidden").is_file()
             and (uploaded / "中文 file.bin").is_file(), "F5 directory upload")
    check((uploaded / ".hidden").read_bytes() == b"hidden", "hidden file")
    check(hashlib.sha256((uploaded / "中文 file.bin").read_bytes()).digest()
          == hashlib.sha256(contents).digest(), "uploaded content")
    time.sleep(.6)
    check((payload / "中文 file.bin").read_bytes() == contents and (data / "result.txt").is_file(),
          "source retention")
    paste_address(412, 136, str(payload / "中文 file.bin"))
    desktop.key("Return")
    time.sleep(.5)
    desktop.key("F5")
    local_upload = data / "中文 file.bin"
    wait_for(local_upload.is_file, "upload file selected via local address bar")
    check(local_upload.read_bytes() == contents, "local address selected the wrong file")
    print("PASS local clipboard path, file selection and F5 upload", flush=True)
    wait_for(lambda: not list(state.parent.glob("task-*.json")), "completed journal cleanup")
    print("PASS updated clipboard path, server card, configured local/remote defaults, forced SFTP upload, download and SHA-256", flush=True)
    desktop.close()
    desktop.start()
    def english_title():
        return "Dual-pane file manager" in command("xprop", "-id", hex(desktop.window), "_NET_WM_NAME")

    desktop.click(1056, 66)
    desktop.click(1046, 100)
    desktop.click(634, 566)
    wait_for(english_title, "switch to English without restarting")
    check(json.loads(config.read_text())["language"] == "en", "saved English preference")
    desktop.close()
    desktop.start()
    wait_for(english_title, "restore English after relaunch")
    desktop.click(1056, 66)
    desktop.click(973, 100)
    desktop.click(634, 566)
    wait_for(lambda: json.loads(config.read_text())["language"] == "zh-CN" and not english_title(),
             "switch back to Chinese")
    check(json.loads(config.read_text())["servers"][0] == saved, "saved server changed")
    print("PASS live language switching, restart and server preservation", flush=True)
    desktop.close()
    print("PASS desktop end-to-end", flush=True)


if __name__ == "__main__":
    main()
