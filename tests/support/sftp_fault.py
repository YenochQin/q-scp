"""Isolated test subsystem. Drop a single response after a real SFTP operation."""
import pathlib
import subprocess
import sys
import time

root = pathlib.Path(sys.argv[1])
fault = (root / "fault").read_text()
server = subprocess.Popen(
    ["/usr/lib/ssh/sftp-server", "-d", str(root / "data")],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
)


def packet(reader):
    prefix = reader.read(4)
    if len(prefix) != 4:
        raise EOFError
    length = int.from_bytes(prefix, "big")
    body = reader.read(length)
    if len(body) != length:
        raise EOFError
    return prefix + body


try:
    while True:
        request = packet(sys.stdin.buffer)
        server.stdin.write(request)
        server.stdin.flush()
        response = packet(server.stdout)
        # WRITE, CLOSE, and EXTENDED hardlink. Omit the status reply, so the
        # client cannot infer the outcome from the transport error.
        op = request[4]
        if ((fault == "write" and op == 6) or
                (fault == "close" and op == 4) or
                (fault == "commit" and op == 200 and b"hardlink@openssh.com" in request)):
            break
        if fault == "slow" and op == 6:
            time.sleep(0.04)
        if fault == "space" and op == 6:
            # SSH_FX_FAILURE is the generic SFTP v3 status for a full disk.
            response = response[:9] + (4).to_bytes(4, "big") + response[13:]
        sys.stdout.buffer.write(response)
        sys.stdout.buffer.flush()
except EOFError:
    pass
finally:
    server.stdin.close()
    server.wait(timeout=2)
