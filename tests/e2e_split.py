#!/usr/bin/env python3
"""Protection contre une chaîne publiée tard, avec de vrais nœuds en regtest et un délai de 6 s au
lieu de 2 h : chaîne plus lourde refusée (même après un redémarrage), nœud isolé qui rejoint les
autres, puis choix manuel de la chaîne.

Lancer depuis la racine du dépôt après `cargo build --release` :
    python3 tests/e2e_split.py
"""
import shutil, subprocess, tempfile, time

import e2e_p2p
from e2e_p2p import BIN, Node, same_tip, wait_for

DELAY = 6
e2e_p2p.ASERT += ["--max-split", str(DELAY)]


def mine(node, count):
    if not hasattr(node, "address"):
        node.wallet("new")
        node.address = node.wallet("address")
    return node.rpc("generate", [count, node.address])[-1]


def main():
    r = subprocess.run([BIN, "--node", "--main", "--max-split", "5"], capture_output=True, text=True)
    assert r.returncode == 1 and "--regtest" in r.stderr, "option refusée sur le réseau principal"
    tmp = tempfile.mkdtemp(prefix="monnaie-split-")
    a, b, c, d, e = nodes = [Node(x, tmp) for x in "abcde"]
    try:
        a.start()
        b.start([a])
        c.start()  # la ferme : mine à part
        d.start()  # un mineur isolé
        ours = mine(a, 5)
        secret = mine(c, 9)
        alone = mine(d, 2)
        wait_for("b suit a", lambda: same_tip(a, b), 10, nodes)
        for n in (a, b):
            wait_for("bloc définitif", lambda: n.rpc("getchains")["final"] == ours, 20, nodes)
        assert d.rpc("getchains")["final"] is None, "un nœud isolé ne fige rien"

        c.stop()
        c.start([a])
        seen = lambda n: [x for x in n.rpc("getchains")["chains"] if x["hash"] == secret]
        wait_for("a connaît la chaîne secrète", lambda: seen(a), 10, nodes)
        time.sleep(2)
        assert a.rpc("getbestblockhash") == ours and b.rpc("getbestblockhash") == ours
        assert seen(a)[0]["refused"] and seen(a)[0]["fork_height"] == 0, seen(a)
        assert any("trop tard" in l for l in a.log), a.log
        assert a.rpc("getblockchaininfo")["initialblockdownload"] is False
        ours = mine(a, 1)
        wait_for("a et b continuent", lambda: b.rpc("getbestblockhash") == ours, 10, nodes)
        print("1. chaîne secrète plus lourde refusée, le réseau continue")

        a.stop()
        a.start()
        wait_for("reconnexion", lambda: a.rpc("getconnectioncount") >= 2 and seen(a), 60, nodes)
        time.sleep(1)
        assert a.rpc("getbestblockhash") == ours
        print("2. toujours refusée après un redémarrage")

        assert d.rpc("getbestblockhash") == alone
        e.start([a, d])
        wait_for("le nœud isolé rejoint les autres", lambda: same_tip(a, d, e), 15, nodes)
        print("3. nœud isolé : a rejoint les autres")

        try:
            a.rpc("choosechain", [secret])
            raise SystemExit("choosechain accepté sans mot de passe")
        except RuntimeError as e:
            assert "mot de passe" in str(e), e
        for n in (a, b):
            r = n.choose(secret)
            wait_for("chaîne choisie", lambda: n.rpc("getbestblockhash") == secret, 15, nodes)
        new = mine(a, 1)
        wait_for("a, b et c d'accord", lambda: same_tip(a, b, c), 15, nodes)
        assert a.rpc("getbestblockhash") == new
        print("4. choix manuel de l'autre chaîne")
        print("TOUT OK")
    finally:
        for n in nodes:
            n.stop()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
