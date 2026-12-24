#!/usr/bin/env python3
"""python3 tests/une_porte.py : le trieur envoie chacun au bon endroit, sans perdre un octet."""

import os
import socket
import subprocess
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def backend(name):
    """Répond son nom, puis renvoie tout ce qu'il reçoit."""
    s = socket.create_server(("127.0.0.1", 0), backlog=600)

    def talk(c):
        try:
            c.sendall(name)
            while d := c.recv(65536):
                c.sendall(bytes(30_000_000) if d.endswith(b"BIG") else d)
        except OSError:
            pass
        c.close()

    def loop():
        while True:
            threading.Thread(target=talk, args=(s.accept()[0],), daemon=True).start()

    threading.Thread(target=loop, daemon=True).start()
    return s.getsockname()[1]


def read(c, n):
    out = b""
    while len(out) < n:
        d = c.recv(n - len(out))
        if not d:
            break
        out += d
    return out


def main():
    with socket.create_server(("127.0.0.1", 0)) as s:
        port = s.getsockname()[1]
    args = [sys.executable, os.path.join(ROOT, "outils", "une_porte.py"), port, backend(b"POOL"), backend(b"NODE")]
    p = subprocess.Popen(list(map(str, args)), stdout=subprocess.PIPE, text=True)
    p.stdout.readline()

    def dial(first):
        c = socket.create_connection(("127.0.0.1", port), 15)
        c.sendall(first)
        return c

    try:
        for first, want in ((b'{"id":1}\n', b"POOL"), (b"\xb3\x7a\xe1\x5d", b"NODE"), (b"\xb3", b"NODE"),
                            (b"GET / HTTP/1.1\r\n", b"POOL"), (b"\x16\x03\x01", b"POOL")):
            c = dial(first)
            assert read(c, 4 + len(first)) == want + first, first
            c.close()
        print("OK  mineur vers la pool, nœud vers le nœud")
        c = dial(b"\xb3")
        data = os.urandom(20_000_000)
        threading.Thread(target=lambda: (c.sendall(data), c.shutdown(socket.SHUT_WR)), daemon=True).start()
        assert read(c, 5 + len(data)) == b"NODE\xb3" + data
        assert c.recv(1) == b""
        print("OK  20 Mo aller et retour, puis fin propre")
        t = time.time()
        c = dial(b"")
        assert read(c, 4) == b"POOL" and 9 < time.time() - t < 12
        print("OK  un visiteur muet va à la pool après 10 s")
        crowd = [dial(b"\xb3") for _ in range(80)]
        time.sleep(1)
        got = sum(read(c, 5) == b"NODE\xb3" for c in crowd)
        assert got == 64, got
        c = dial(b"{")
        assert read(c, 5) == b"POOL{"
        for x in crowd:
            x.close()
        time.sleep(6)
        assert read(dial(b"\xb3"), 5) == b"NODE\xb3"
        print("OK  80 nœuds d'un coup : 64 servis, la pool reste ouverte, les places reviennent")
        # Des visiteurs qui demandent beaucoup, raccrochent à moitié et ne lisent rien.
        fds = lambda: len(os.listdir(f"/proc/{p.pid}/fd"))
        time.sleep(1)
        before, deaf = fds(), []
        for _ in range(20):
            c = dial(b"\xb3BIG")
            c.shutdown(socket.SHUT_WR)
            deaf.append(c)
        time.sleep(1)
        most = fds()
        time.sleep(12)
        assert most > before + 20 and fds() <= before + 1, (before, most, fds())
        print("OK  ceux qui ne lisent rien sont coupés, leurs connexions aussi")
        assert p.poll() is None
    finally:
        p.terminate()
        assert p.wait(5) == 0


if __name__ == "__main__":
    main()
