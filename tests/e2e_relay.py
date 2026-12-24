#!/usr/bin/env python3
"""Nœud joint à travers un relais, en regtest : un petit relais TCP remplace le vrai. Le visiteur
télécharge la chaîne et ses blocs reviennent, sans que le nœud le prenne pour une machine de la maison.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_relay.py
"""
import shutil, socket, tempfile, threading

import e2e_p2p
from e2e_p2p import Node, free_port, wait_for


def pipe(a, b):
    try:
        while data := a.recv(65536):
            b.sendall(data)
    except OSError:
        pass
    for s in (a, b):
        try:
            s.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def relay(port, target):
    server = socket.create_server(("127.0.0.1", port))

    def serve():
        while True:
            a, _ = server.accept()
            b = socket.create_connection(("127.0.0.1", target))
            for x, y in ((a, b), (b, a)):
                threading.Thread(target=pipe, args=(x, y), daemon=True).start()
    threading.Thread(target=serve, daemon=True).start()


def start(node, peers, *more, **kw):
    kept = e2e_p2p.ASERT[:]
    e2e_p2p.ASERT += more
    try:
        node.start(peers, **kw)
    finally:
        e2e_p2p.ASERT[:] = kept


def main():
    tmp = tempfile.mkdtemp(prefix="monnaie-relay-")
    home, guest = nodes = [Node(x, tmp) for x in ("home", "guest")]
    inside, public = free_port(), free_port()
    try:
        relay(public, inside)
        start(home, [], "--only-peers", "--relay-listen", f"127.0.0.1:{inside}", listen=False)
        home.wallet("new")
        tip = home.rpc("generate", [15, home.wallet("address")])[-1]
        start(guest, [], "--peer", f"127.0.0.1:{public}", listen=False)
        wait_for("chaîne reçue", lambda: guest.rpc("getbestblockhash") == tip, 15, nodes)
        print("1. le visiteur a la chaîne")
        guest.wallet("new")
        tip = guest.rpc("generate", [2, guest.wallet("address")])[-1]
        wait_for("blocs du visiteur", lambda: home.rpc("getbestblockhash") == tip, 15, nodes)
        peers = home.rpc("getpeerinfo")
        assert len(peers) == 1 and peers[0]["addr"].startswith("240.0."), peers
        print("2. ses blocs arrivent, et il reste un inconnu")
        print("TOUT OK")
    finally:
        for n in nodes:
            n.stop()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
